//! Maps to: CC `utils/bash/ast.ts:1-2679`.
//!
//! AST-based bash command analysis: the tree [`parse_command_raw`] builds
//! (CC's `bashParser.ts`, ported in `bash_parser.rs`) is walked with an
//! explicit allowlist of node types. Any node type not in the allowlist makes
//! the whole command `too-complex`, which goes through the normal permission
//! prompt. The walk answers one question: can a trustworthy argv be produced
//! for each simple command in this string?
//!
//! Function for function as CC, in CC's order, under CC's names in
//! snake_case. The tree has no named/anonymous distinction, no fields and no
//! error flags (CC's `TsNode`), so every walker goes over all `children` and
//! dispatches on `type`, as CC's does. Forms that differ from TypeScript
//! throughout:
//!
//! - CC's walkers return a `ParseForSecurityResult` for an error and `null`
//!   (or a string, or a value) for success; here that is `Err(result)` and
//!   `Ok(..)`, passed up with `?`. `walkCommand`'s `{kind: 'simple',
//!   commands: [one]}` is `Ok(SimpleCommand)`.
//! - `Map<string, string>` scopes are `HashMap`s; `new Map(m)` is a clone.
//! - The regex literals are `regress` regexes with CC's source text, so `\s`,
//!   `\d`, `\b` and `.` keep their JS meaning. CC tests them without the `u`
//!   flag, on UTF-16 code units; every class in them takes both halves of a
//!   surrogate pair or neither, so testing on characters gives the same
//!   answers.
//! - `.length` is the UTF-16 length where CC compares it.

use std::collections::HashMap;
use std::sync::LazyLock;

use super::bash_parser::{ParseAbort, SHELL_KEYWORDS};
use super::parser::{Node, ParseCommandRawResult, parse_command_raw};
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::JsTrim;

/// A CC regex literal, compiled once.
macro_rules! js_regex {
    ($source:expr) => {
        LazyLock::new(|| regress::Regex::new($source).expect("CC ast.ts regex literal"))
    };
}

/// Maps to: CC `ast.ts:25-29` `Redirect`. `fd` is CC's `Number(text)` of an
/// all-digit `file_descriptor`, which no caller reads; past `u32` it is
/// `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    pub op: String,
    pub target: String,
    pub fd: Option<u32>,
}

/// Maps to: CC `ast.ts:35` `SimpleCommand.envVars` element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentVariable {
    pub name: String,
    pub value: String,
}

/// Maps to: CC `ast.ts:31-40` `SimpleCommand`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimpleCommand {
    /// argv[0] is the command name, rest are arguments with quotes already resolved
    pub argv: Vec<String>,
    /// Leading VAR=val assignments
    pub env_vars: Vec<EnvironmentVariable>,
    /// Output/input redirects
    pub redirects: Vec<Redirect>,
    /// Original source span for this command (for UI display)
    pub text: String,
}

/// Maps to: CC `ast.ts:42-45` `ParseForSecurityResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseForSecurityResult {
    Simple {
        commands: Vec<SimpleCommand>,
    },
    TooComplex {
        reason: String,
        node_type: Option<String>,
        /// Rust-only: the `PARSE_ABORTED` result came from one of this port's
        /// two depth bounds, the parser's (`ParseAbort::Depth`,
        /// `bash_parser.rs` `MAX_PARSE_DEPTH`) or the walk's
        /// ([`MAX_WALK_DEPTH`]), which CC does not have. The permission check
        /// does not read it: it matches deny and ask rules per segment for
        /// every too-complex result (`bash_permissions.rs#with_segment_rules`);
        /// the tests read it to tell these aborts from CC's own.
        depth_exceeded: bool,
    },
    ParseUnavailable,
}

/// Maps to: CC `ast.ts:54-59` `STRUCTURAL_TYPES`.
const STRUCTURAL_TYPES: [&str; 4] = ["program", "list", "pipeline", "redirected_statement"];

/// Maps to: CC `ast.ts:65` `SEPARATOR_TYPES`.
const SEPARATOR_TYPES: [&str; 7] = ["&&", "||", "|", ";", "&", "|&", "\n"];

/// Maps to: CC `ast.ts:74` `CMDSUB_PLACEHOLDER`.
const CMDSUB_PLACEHOLDER: &str = "__CMDSUB_OUTPUT__";

/// Maps to: CC `ast.ts:82` `VAR_PLACEHOLDER`.
const VAR_PLACEHOLDER: &str = "__TRACKED_VAR__";

/// Maps to: CC `ast.ts:94-96` `containsAnyPlaceholder`.
fn contains_any_placeholder(value: &str) -> bool {
    value.contains(CMDSUB_PLACEHOLDER) || value.contains(VAR_PLACEHOLDER)
}

/// Maps to: CC `ast.ts:110` `BARE_VAR_UNSAFE_RE`.
static BARE_VAR_UNSAFE_RE: LazyLock<regress::Regex> = js_regex!(r"[ \t\n*?[]");

/// Maps to: CC `ast.ts:113-115`, the stdbuf flag forms.
static STDBUF_SHORT_SEP_RE: LazyLock<regress::Regex> = js_regex!(r"^-[ioe]$");
static STDBUF_SHORT_FUSED_RE: LazyLock<regress::Regex> = js_regex!(r"^-[ioe].");
static STDBUF_LONG_RE: LazyLock<regress::Regex> = js_regex!(r"^--(input|output|error)=");

/// Maps to: CC `ast.ts:125-149` `SAFE_ENV_VARS`.
const SAFE_ENV_VARS: [&str; 20] = [
    "HOME",
    "PWD",
    "OLDPWD",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "HOSTNAME",
    "UID",
    "EUID",
    "PPID",
    "RANDOM",
    "SECONDS",
    "LINENO",
    "TMPDIR",
    "BASH_VERSION",
    "BASHPID",
    "SHLVL",
    "HISTFILE",
    "IFS",
];

/// Maps to: CC `ast.ts:167-174` `SPECIAL_VAR_NAMES`.
const SPECIAL_VAR_NAMES: [&str; 6] = ["?", "$", "!", "#", "0", "-"];

/// Maps to: CC `ast.ts:186-205` `DANGEROUS_TYPES`, in CC's order (which
/// [`node_type_id`] indexes).
const DANGEROUS_TYPES: [&str; 18] = [
    "command_substitution",
    "process_substitution",
    "expansion",
    "simple_expansion",
    "brace_expression",
    "subshell",
    "compound_statement",
    "for_statement",
    "while_statement",
    "until_statement",
    "if_statement",
    "case_statement",
    "function_definition",
    "test_command",
    "ansi_c_string",
    "translated_string",
    "herestring_redirect",
    "heredoc_redirect",
];

/// Maps to: CC `ast.ts:212-218` `nodeTypeId`: 0 = unknown/other, -1 = ERROR,
/// -2 = pre-check (no node type).
pub fn node_type_id(node_type: Option<&str>) -> i32 {
    let Some(node_type) = node_type.filter(|node_type| !node_type.is_empty()) else {
        return -2;
    };
    if node_type == "ERROR" {
        return -1;
    }
    DANGEROUS_TYPES
        .iter()
        .position(|dangerous| *dangerous == node_type)
        .map_or(0, |i| i as i32 + 1)
}

/// Maps to: CC `ast.ts:224-234` `REDIRECT_OPS`, which maps each operator to
/// itself. CC tests `child.type in REDIRECT_OPS`, which would also take
/// `Object.prototype`'s keys; no node type the parser builds is one of them.
const REDIRECT_OPS: [&str; 9] = [">", ">>", "<", ">&", "<&", ">|", "&>", "&>>", "<<<"];

/// Maps to: CC `ast.ts:245` `BRACE_EXPANSION_RE`.
static BRACE_EXPANSION_RE: LazyLock<regress::Regex> = js_regex!(r"\{[^{}\s]*(,|\.\.)[^{}\s]*\}");

/// Maps to: CC `ast.ts:254` `CONTROL_CHAR_RE`.
static CONTROL_CHAR_RE: LazyLock<regress::Regex> = js_regex!(r"[\x00-\x08\x0B-\x1F\x7F]");

/// Maps to: CC `ast.ts:262-263` `UNICODE_WHITESPACE_RE`.
static UNICODE_WHITESPACE_RE: LazyLock<regress::Regex> =
    js_regex!(r"[\u00A0\u1680\u2000-\u200B\u2028\u2029\u202F\u205F\u3000\uFEFF]");

/// Maps to: CC `ast.ts:279` `BACKSLASH_WHITESPACE_RE`.
static BACKSLASH_WHITESPACE_RE: LazyLock<regress::Regex> = js_regex!(r"\\[ \t]|[^ \t\n\\]\\\n");

/// Maps to: CC `ast.ts:287` `ZSH_TILDE_BRACKET_RE`.
static ZSH_TILDE_BRACKET_RE: LazyLock<regress::Regex> = js_regex!(r"~\[");

/// Maps to: CC `ast.ts:297` `ZSH_EQUALS_EXPANSION_RE`.
static ZSH_EQUALS_EXPANSION_RE: LazyLock<regress::Regex> = js_regex!(r"(?:^|[\s;&|])=[a-zA-Z_]");

/// Maps to: CC `ast.ts:314` `BRACE_WITH_QUOTE_RE`.
static BRACE_WITH_QUOTE_RE: LazyLock<regress::Regex> = js_regex!(r#"\{[^}]*['"]"#);

/// Maps to: CC `ast.ts:331-371` `maskBracesInQuotedContexts`. CC indexes
/// UTF-16 code units and compares each with an ASCII character, so walking
/// characters gives the same output.
fn mask_braces_in_quoted_contexts(cmd: &str) -> String {
    // Fast path: no `{` → nothing to mask.
    if !cmd.contains('{') {
        return cmd.to_string();
    }
    let chars = cmd.chars().collect::<Vec<_>>();
    let mut out = String::with_capacity(cmd.len());
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            // Bash single quotes: no escapes, `'` always terminates.
            if c == '\'' {
                in_single = false;
            }
            out.push(if c == '{' { ' ' } else { c });
            i += 1;
        } else if in_double {
            // Bash double quotes: `\` escapes `"` and `\`.
            if c == '\\' && matches!(chars.get(i + 1), Some('"' | '\\')) {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
            } else {
                if c == '"' {
                    in_double = false;
                }
                out.push(if c == '{' { ' ' } else { c });
                i += 1;
            }
        } else {
            // Unquoted: `\` escapes any next char.
            if c == '\\' && i + 1 < chars.len() {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
            } else {
                if c == '\'' {
                    in_single = true;
                } else if c == '"' {
                    in_double = true;
                }
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Maps to: CC `ast.ts:373` `DOLLAR`.
const DOLLAR: &str = "$";

/// Maps to: CC `ast.ts:381-392` `parseForSecurity`. Synchronous: the parser
/// needs no initialization (`bash_parser.rs#ensure_parser_initialized`).
pub fn parse_for_security(cmd: &str) -> ParseForSecurityResult {
    // parseCommandRaw('') returns null (falsy check), so short-circuit here.
    // Don't use .trim() — it strips Unicode whitespace which the pre-checks
    // in parseForSecurityFromAst need to see and reject.
    if cmd.is_empty() {
        return ParseForSecurityResult::Simple {
            commands: Vec::new(),
        };
    }
    match parse_command_raw(cmd) {
        ParseCommandRawResult::Unavailable => ParseForSecurityResult::ParseUnavailable,
        ParseCommandRawResult::Parsed(root) => parse_for_security_from_ast(cmd, Ok(&root)),
        ParseCommandRawResult::ParseAborted(abort) => parse_for_security_from_ast(cmd, Err(abort)),
    }
}

/// Maps to: CC `ast.ts:400-460` `parseForSecurityFromAst`. `root` is CC's
/// `Node | typeof PARSE_ABORTED`, the abort with its Rust-only reason.
pub fn parse_for_security_from_ast(
    cmd: &str,
    root: Result<&Node<'_>, ParseAbort>,
) -> ParseForSecurityResult {
    let pre_check = |reason: &str| ParseForSecurityResult::TooComplex {
        reason: reason.to_string(),
        node_type: None,
        depth_exceeded: false,
    };
    // Pre-checks: characters that cause the parser and bash to disagree on
    // word boundaries. Everything after this point trusts the parser's
    // tokenization.
    if CONTROL_CHAR_RE.find(cmd).is_some() {
        return pre_check("Contains control characters");
    }
    if UNICODE_WHITESPACE_RE.find(cmd).is_some() {
        return pre_check("Contains Unicode whitespace");
    }
    if BACKSLASH_WHITESPACE_RE.find(cmd).is_some() {
        return pre_check("Contains backslash-escaped whitespace");
    }
    if ZSH_TILDE_BRACKET_RE.find(cmd).is_some() {
        return pre_check("Contains zsh ~[ dynamic directory syntax");
    }
    if ZSH_EQUALS_EXPANSION_RE.find(cmd).is_some() {
        return pre_check("Contains zsh =cmd equals expansion");
    }
    if BRACE_WITH_QUOTE_RE
        .find(&mask_braces_in_quoted_contexts(cmd))
        .is_some()
    {
        return pre_check("Contains brace with quote character (expansion obfuscation)");
    }

    let trimmed = cmd.js_trim();
    if trimmed.is_empty() {
        return ParseForSecurityResult::Simple {
            commands: Vec::new(),
        };
    }

    match root {
        // SECURITY: module loaded but parse aborted (timeout / node budget /
        // depth). Fail closed: too-complex → ask.
        Err(abort) => parse_aborted(abort == ParseAbort::Depth),
        Ok(root) => walk_program(root),
    }
}

/// CC's `PARSE_ABORTED` result (`ast.ts:451-456`), which the walk's depth
/// bound also gives; `depth_exceeded` marks the aborts of either depth bound.
fn parse_aborted(depth_exceeded: bool) -> ParseForSecurityResult {
    ParseForSecurityResult::TooComplex {
        reason: "Parser aborted (timeout or resource limit) — possible adversarial input"
            .to_string(),
        node_type: Some("PARSE_ABORT".to_string()),
        depth_exceeded,
    }
}

/// DEVIATION: a bound on the depth of the recursive walk, which CC does not
/// have. CC's walk recurses once per nesting level, bounded only by the JS
/// stack: a `RangeError` there is not caught (`parseForSecurityFromAst` has
/// no `try`), so the permission check throws. A Rust stack overflow cannot be
/// caught and aborts the process, so past this depth the walk ends with CC's
/// `PARSE_ABORTED` result: too complex, which asks. The depth counts the live
/// calls of the walk's recursive dispatchers, [`collect_commands`],
/// [`walk_argument`], [`walk_test_expr`] and [`walk_arithmetic`]; every cycle
/// in the walk passes through one of them.
///
/// The parser's own bound (`bash_parser.rs` `MAX_PARSE_DEPTH`, 32 counted
/// parser levels) stops every recursive nesting first. The trees that reach
/// this bound are the ones the parser builds in a loop, whose depth grows
/// without parser recursion: `a && b && …` (a left-nested `list` per `&&`),
/// `a>b&&…` (a `redirected_statement` and a `list` per link), `a 2>b | …`,
/// `[[ a && … ]]`, `$((1+1+…))`.
///
/// The value is measured on the smallest stack the walk runs on in
/// production, 2 MiB, the default of a tokio worker and of a std thread: the
/// process runtime's workers recheck queued permission requests
/// (`leader_permission_bridge.rs#recheck_queued_permissions`), and
/// `process_runtime.rs#block_on_from_sync` runs on a std thread under a
/// `current_thread` runtime. [`collect_commands`] holds all of CC's branches
/// in one function, and a debug build gives each branch's temporaries a slot
/// of its own: about 9.2 KB per counted level for `a && …`, 9.9 KB for
/// `a>b&&…`, where a release build takes about 0.74 KB. At 80 the deepest walk
/// of 69 nesting shapes within the 10,000-unit limit takes at most about
/// 913 KB in a debug build (44% of 2 MiB, the share `MAX_PARSE_DEPTH` leaves
/// the parser), at 150 it took 1.62 MB. The same constant holds for a release
/// build, whose margin is not used to raise it. A command past the bound
/// that CC still walks asks; its deny and ask rules are matched per segment
/// (`bash_permissions.rs#with_segment_rules`).
const MAX_WALK_DEPTH: usize = 80;

thread_local! {
    /// Depth of the walk running on this thread; see [`MAX_WALK_DEPTH`].
    static WALK_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One counted level of the walk, released when the dispatcher returns. A
/// thread-local count keeps the walkers' signatures CC's; the walk is
/// synchronous, so a thread runs one at a time.
struct WalkDepth;

impl WalkDepth {
    fn enter() -> Result<Self, ParseForSecurityResult> {
        let depth = WALK_DEPTH.with(|depth| {
            depth.set(depth.get() + 1);
            depth.get()
        });
        let level = Self;
        if depth > MAX_WALK_DEPTH {
            return Err(parse_aborted(true));
        }
        Ok(level)
    }
}

impl Drop for WalkDepth {
    fn drop(&mut self) {
        WALK_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Maps to: CC `ast.ts:462-476` `walkProgram`.
fn walk_program(root: &Node<'_>) -> ParseForSecurityResult {
    // Any unhandled node type (including ERROR) falls through to tooComplex()
    // in collectCommands' default branch.
    let mut commands = Vec::new();
    // Variables assigned earlier in the same command.
    let mut var_scope = HashMap::new();
    if let Err(err) = collect_commands(root, &mut commands, &mut var_scope) {
        return err;
    }
    ParseForSecurityResult::Simple { commands }
}

/// Maps to: CC `ast.ts:482-955` `collectCommands`.
fn collect_commands(
    node: &Node<'_>,
    commands: &mut Vec<SimpleCommand>,
    var_scope: &mut HashMap<String, String>,
) -> Result<(), ParseForSecurityResult> {
    let _depth = WalkDepth::enter()?;
    if node.r#type == "command" {
        // `commands` is the innerCommands accumulator — any $() extracted
        // during walkCommand gets appended alongside the outer command.
        let command = walk_command(node, Vec::new(), commands, var_scope)?;
        commands.push(command);
        return Ok(());
    }

    if node.r#type == "redirected_statement" {
        return walk_redirected_statement(node, commands, var_scope);
    }

    if node.r#type == "comment" {
        return Ok(());
    }

    if STRUCTURAL_TYPES.contains(&node.r#type) {
        // SECURITY: `||`, `|`, `|&`, `&` must NOT carry varScope linearly:
        // the `||` RHS runs conditionally, `|`/`|&` stages run in subshells,
        // the `&` LHS runs in a background subshell. Snapshot the incoming
        // scope at entry and reset to it after these separators; `&&` and `;`
        // carry scope. For `pipeline` every stage runs in a subshell, so it
        // starts with a copy.
        let is_pipeline = node.r#type == "pipeline";
        let mut needs_snapshot = false;
        if !is_pipeline {
            for c in &node.children {
                if c.r#type == "||" || c.r#type == "&" {
                    needs_snapshot = true;
                    break;
                }
            }
        }
        let snapshot = needs_snapshot.then(|| var_scope.clone());
        // CC's `scope` is the caller's map itself until the first reset; `owned`
        // is `Some` once `scope` is a map of its own.
        let mut owned = is_pipeline.then(|| var_scope.clone());
        for child in &node.children {
            if SEPARATOR_TYPES.contains(&child.r#type) {
                if matches!(child.r#type, "||" | "|" | "|&" | "&") {
                    owned = Some(snapshot.as_ref().unwrap_or(var_scope).clone());
                }
                continue;
            }
            let scope = match owned.as_mut() {
                Some(scope) => scope,
                None => &mut *var_scope,
            };
            collect_commands(child, commands, scope)?;
        }
        return Ok(());
    }

    if node.r#type == "negated_command" {
        // `! cmd` inverts exit code only. Recurse into the wrapped command.
        for child in &node.children {
            if child.r#type == "!" {
                continue;
            }
            return collect_commands(child, commands, var_scope);
        }
        return Ok(());
    }

    if node.r#type == "declaration_command" {
        // `export`/`local`/`readonly`/`declare`/`typeset`. argv[0] is the
        // builtin name so `Bash(export:*)` rules match.
        static NAMEREF_INTEGER_ARRAY_FLAG_RE: LazyLock<regress::Regex> =
            js_regex!(r"^-[a-zA-Z]*[niaA]");
        static SUBSCRIPTED_POSITIONAL_RE: LazyLock<regress::Regex> = js_regex!(r"^[^=]*\[");
        let mut argv: Vec<String> = Vec::new();
        for child in &node.children {
            match child.r#type {
                "export" | "local" | "readonly" | "declare" | "typeset" => {
                    argv.push(child.text.to_string());
                }
                "word" | "number" | "raw_string" | "string" | "concatenation" => {
                    let arg = walk_argument(child, commands, var_scope)?;
                    let scoped = matches!(
                        argv.first().map(String::as_str),
                        Some("declare" | "typeset" | "local")
                    );
                    // SECURITY: declare/typeset/local flags that change
                    // assignment semantics (-n nameref, -i integer, -a/-A
                    // array) break the static model.
                    if scoped && NAMEREF_INTEGER_ARRAY_FLAG_RE.find(&arg).is_some() {
                        return Err(ParseForSecurityResult::TooComplex {
                            reason: format!(
                                "declare flag {arg} changes assignment semantics (nameref/integer/array)"
                            ),
                            node_type: Some("declaration_command".to_string()),
                            depth_exceeded: false,
                        });
                    }
                    // SECURITY: a bare positional with a subscript evaluates
                    // it arithmetically, running $(cmd) in it.
                    if scoped
                        && !arg.starts_with('-')
                        && SUBSCRIPTED_POSITIONAL_RE.find(&arg).is_some()
                    {
                        return Err(ParseForSecurityResult::TooComplex {
                            reason: format!(
                                "declare positional '{arg}' contains array subscript — bash evaluates $(cmd) in subscripts"
                            ),
                            node_type: Some("declaration_command".to_string()),
                            depth_exceeded: false,
                        });
                    }
                    argv.push(arg);
                }
                "variable_assignment" => {
                    let ev = walk_variable_assignment(child, commands, var_scope)?;
                    // export/declare assignments populate the scope so later
                    // $VAR refs resolve.
                    apply_var_to_scope(var_scope, &ev);
                    argv.push(format!("{}={}", ev.name, ev.value));
                }
                // `export FOO` — bare name, no assignment.
                "variable_name" => argv.push(child.text.to_string()),
                _ => return Err(too_complex(child)),
            }
        }
        commands.push(SimpleCommand {
            argv,
            env_vars: Vec::new(),
            redirects: Vec::new(),
            text: node.text.to_string(),
        });
        return Ok(());
    }

    if node.r#type == "variable_assignment" {
        // Bare `VAR=value` at statement level: inert, not pushed to commands;
        // the value is validated, and populates the scope.
        let ev = walk_variable_assignment(node, commands, var_scope)?;
        apply_var_to_scope(var_scope, &ev);
        return Ok(());
    }

    if node.r#type == "for_statement" {
        // `for VAR in WORD...; do BODY; done`. SECURITY: the loop var is
        // always treated as unknown-value (VAR_PLACEHOLDER): iteration words
        // can be absolute paths, globs or flags.
        let mut loop_var: Option<&str> = None;
        let mut do_group: Option<&Node<'_>> = None;
        for child in &node.children {
            if child.r#type == "variable_name" {
                loop_var = Some(child.text);
            } else if child.r#type == "do_group" {
                do_group = Some(child);
            } else if matches!(child.r#type, "for" | "in" | "select" | ";") {
                continue; // structural tokens
            } else if child.r#type == "command_substitution" {
                // `for i in $(seq 1 3)` — inner cmd IS extracted and rule-checked.
                collect_command_substitution(child, commands, var_scope)?;
            } else {
                // Iteration values — validated, value discarded.
                walk_argument(child, commands, var_scope)?;
            }
        }
        let (Some(loop_var), Some(do_group)) = (loop_var, do_group) else {
            return Err(too_complex(node));
        };
        // SECURITY: `for PS4 in '$(id)'` sets PS4 without
        // walkVariableAssignment's checks.
        if loop_var == "PS4" || loop_var == "IFS" {
            return Err(ParseForSecurityResult::TooComplex {
                reason: format!("{loop_var} as loop variable bypasses assignment validation"),
                node_type: Some("for_statement".to_string()),
                depth_exceeded: false,
            });
        }
        // SECURITY: Body uses a scope COPY; the loop var itself is set in the
        // REAL scope (bash: $i is still set after the loop).
        var_scope.insert(loop_var.to_string(), VAR_PLACEHOLDER.to_string());
        let mut body_scope = var_scope.clone();
        for c in &do_group.children {
            if matches!(c.r#type, "do" | "done" | ";") {
                continue;
            }
            collect_commands(c, commands, &mut body_scope)?;
        }
        return Ok(());
    }

    if node.r#type == "if_statement" || node.r#type == "while_statement" {
        // Condition commands use the REAL varScope (they always run); branch
        // bodies use COPIES (they may not). `if_statement` children: if,
        // COND..., then, THEN-BODY..., [elif_clause...], [else_clause], fi;
        // condition and then-body are told apart by the `then` token.
        static READ_VAR_NAME_RE: LazyLock<regress::Regex> = js_regex!(r"^[A-Za-z_][A-Za-z0-9_]*$");
        let mut seen_then = false;
        for child in &node.children {
            if matches!(
                child.r#type,
                "if" | "fi" | "else" | "elif" | "while" | "until" | ";"
            ) {
                continue;
            }
            if child.r#type == "then" {
                seen_then = true;
                continue;
            }
            if child.r#type == "do_group" {
                // while body: scope COPY, with any `read VAR` tracking from
                // the condition.
                let mut body_scope = var_scope.clone();
                for c in &child.children {
                    if matches!(c.r#type, "do" | "done" | ";") {
                        continue;
                    }
                    collect_commands(c, commands, &mut body_scope)?;
                }
                continue;
            }
            if child.r#type == "elif_clause" || child.r#type == "else_clause" {
                let mut branch_scope = var_scope.clone();
                for c in &child.children {
                    if matches!(c.r#type, "elif" | "else" | "then" | ";") {
                        continue;
                    }
                    collect_commands(c, commands, &mut branch_scope)?;
                }
                continue;
            }
            // Condition (seenThen=false) or then-body (seenThen=true).
            let before = commands.len();
            if seen_then {
                let mut target_scope = var_scope.clone();
                collect_commands(child, commands, &mut target_scope)?;
            } else {
                collect_commands(child, commands, var_scope)?;
            }
            // If the condition included `read VAR...`, track the vars in the
            // REAL scope as unknown values.
            if !seen_then {
                for c in &commands[before..] {
                    if c.argv.first().map(String::as_str) != Some("read") {
                        continue;
                    }
                    for a in &c.argv[1..] {
                        // Skip flags; track bare identifier args as var names.
                        if !a.starts_with('-') && READ_VAR_NAME_RE.find(a).is_some() {
                            // SECURITY: commands is a flat accumulator, so a
                            // `read` that may not run (`true || read VAR`,
                            // `echo | read VAR`) cannot be told apart; fail
                            // closed when it would overwrite a tracked literal.
                            if let Some(existing) = var_scope.get(a.as_str())
                                && !contains_any_placeholder(existing)
                            {
                                return Err(ParseForSecurityResult::TooComplex {
                                    reason: format!(
                                        "'read {a}' in condition may not execute (||/pipeline/subshell); cannot prove it overwrites tracked literal '{existing}'"
                                    ),
                                    node_type: Some("if_statement".to_string()),
                                    depth_exceeded: false,
                                });
                            }
                            var_scope.insert(a.clone(), VAR_PLACEHOLDER.to_string());
                        }
                    }
                }
            }
        }
        return Ok(());
    }

    if node.r#type == "subshell" {
        // `(cmd1; cmd2)`: isolated scope, a COPY of varScope.
        let mut inner_scope = var_scope.clone();
        for child in &node.children {
            if child.r#type == "(" || child.r#type == ")" {
                continue;
            }
            collect_commands(child, commands, &mut inner_scope)?;
        }
        return Ok(());
    }

    if node.r#type == "test_command" {
        // `[[ EXPR ]]` or `[ EXPR ]`, pushed as a synthetic command with
        // argv[0]='[[' so permission rules can match.
        let mut argv = vec!["[[".to_string()];
        for child in &node.children {
            if child.r#type == "[[" || child.r#type == "]]" {
                continue;
            }
            if child.r#type == "[" || child.r#type == "]" {
                continue;
            }
            walk_test_expr(child, &mut argv, commands, var_scope)?;
        }
        commands.push(SimpleCommand {
            argv,
            env_vars: Vec::new(),
            redirects: Vec::new(),
            text: node.text.to_string(),
        });
        return Ok(());
    }

    if node.r#type == "unset_command" {
        // `unset FOO BAR`, `unset -f func`: removes shell variables/functions.
        let mut argv = Vec::new();
        for child in &node.children {
            match child.r#type {
                "unset" => argv.push(child.text.to_string()),
                "variable_name" => {
                    argv.push(child.text.to_string());
                    // SECURITY: subsequent `$VAR` references must reject.
                    var_scope.remove(child.text);
                }
                "word" => {
                    let arg = walk_argument(child, commands, var_scope)?;
                    argv.push(arg);
                }
                _ => return Err(too_complex(child)),
            }
        }
        commands.push(SimpleCommand {
            argv,
            env_vars: Vec::new(),
            redirects: Vec::new(),
            text: node.text.to_string(),
        });
        return Ok(());
    }

    Err(too_complex(node))
}

/// Maps to: CC `ast.ts:962-1009` `walkTestExpr`.
fn walk_test_expr(
    node: &Node<'_>,
    argv: &mut Vec<String>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<(), ParseForSecurityResult> {
    let _depth = WalkDepth::enter()?;
    match node.r#type {
        "unary_expression"
        | "binary_expression"
        | "negated_expression"
        | "parenthesized_expression" => {
            for c in &node.children {
                walk_test_expr(c, argv, inner_commands, var_scope)?;
            }
            Ok(())
        }
        "test_operator" | "!" | "(" | ")" | "&&" | "||" | "==" | "=" | "!=" | "<" | ">" | "=~" => {
            argv.push(node.text.to_string());
            Ok(())
        }
        "regex" | "extglob_pattern" => {
            // RHS of =~ or ==/!= in [[ ]]. Pattern text only.
            argv.push(node.text.to_string());
            Ok(())
        }
        _ => {
            // Operand — word, string, number, etc.
            let arg = walk_argument(node, inner_commands, var_scope)?;
            argv.push(arg);
            Ok(())
        }
    }
}

/// Maps to: CC `ast.ts:1017-1065` `walkRedirectedStatement`.
fn walk_redirected_statement(
    node: &Node<'_>,
    commands: &mut Vec<SimpleCommand>,
    var_scope: &mut HashMap<String, String>,
) -> Result<(), ParseForSecurityResult> {
    let mut redirects = Vec::new();
    let mut inner_command: Option<&Node<'_>> = None;

    for child in &node.children {
        if child.r#type == "file_redirect" {
            // `commands` so $() in redirect targets is extracted.
            let r = walk_file_redirect(child, commands, var_scope)?;
            redirects.push(r);
        } else if child.r#type == "heredoc_redirect" {
            walk_heredoc_redirect(child)?;
        } else if matches!(
            child.r#type,
            "command"
                | "pipeline"
                | "list"
                | "negated_command"
                | "declaration_command"
                | "unset_command"
        ) {
            inner_command = Some(child);
        } else {
            return Err(too_complex(child));
        }
    }

    let Some(inner_command) = inner_command else {
        // `> file` alone truncates the file: a command with empty argv, so
        // downstream sees the write.
        commands.push(SimpleCommand {
            argv: Vec::new(),
            env_vars: Vec::new(),
            redirects,
            text: node.text.to_string(),
        });
        return Ok(());
    };

    let before = commands.len();
    collect_commands(inner_command, commands, var_scope)?;
    if commands.len() > before
        && !redirects.is_empty()
        && let Some(last) = commands.last_mut()
    {
        last.redirects.extend(redirects);
    }
    Ok(())
}

/// Maps to: CC `ast.ts:1071-1128` `walkFileRedirect`.
fn walk_file_redirect(
    node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<Redirect, ParseForSecurityResult> {
    let mut op: Option<&str> = None;
    let mut target: Option<String> = None;
    let mut fd: Option<u32> = None;

    for child in &node.children {
        if child.r#type == "file_descriptor" {
            fd = child.text.parse::<u32>().ok();
        } else if REDIRECT_OPS.contains(&child.r#type) {
            op = Some(child.r#type);
        } else if child.r#type == "word" || child.r#type == "number" {
            // SECURITY: `number` can hold an expansion child via `NN#<expansion>`.
            if !child.children.is_empty() {
                return Err(too_complex(child));
            }
            // `echo foo > {a,b}` is an ambiguous redirect in bash.
            if BRACE_EXPANSION_RE.find(child.text).is_some() {
                return Err(too_complex(child));
            }
            // Bash quote removal turns `\X` → `X`.
            target = Some(unescape_backslashes(child.text));
        } else if child.r#type == "raw_string" {
            target = Some(strip_raw_string(child.text));
        } else if child.r#type == "string" {
            target = Some(walk_string(child, inner_commands, var_scope)?);
        } else if child.r#type == "concatenation" {
            // `echo > "foo"bar`.
            target = Some(walk_argument(child, inner_commands, var_scope)?);
        } else {
            return Err(too_complex(child));
        }
    }

    match (op, target) {
        (Some(op), Some(target)) => Ok(Redirect {
            op: op.to_string(),
            target,
            fd,
        }),
        _ => Err(ParseForSecurityResult::TooComplex {
            reason: "Unrecognized redirect shape".to_string(),
            node_type: Some(node.r#type.to_string()),
            depth_exceeded: false,
        }),
    }
}

/// CC `text.replace(/\\(.)/g, '$1')` (`ast.ts:1101`, `:1425`): a backslash
/// and the character after it become that character, unless it is a line
/// terminator, which `.` does not match.
fn unescape_backslashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && !matches!(next, '\n' | '\r' | '\u{2028}' | '\u{2029}')
        {
            out.push(next);
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Maps to: CC `ast.ts:1143-1193` `walkHeredocRedirect`. Only
/// quoted-delimiter heredocs (<<'EOF') are safe: unquoted ones undergo full
/// expansion in the body, backticks included.
fn walk_heredoc_redirect(node: &Node<'_>) -> Result<(), ParseForSecurityResult> {
    let mut start_text: Option<&str> = None;
    let mut body: Option<&Node<'_>> = None;

    for child in &node.children {
        if child.r#type == "heredoc_start" {
            start_text = Some(child.text);
        } else if child.r#type == "heredoc_body" {
            body = Some(child);
        } else if matches!(
            child.r#type,
            "<<" | "<<-" | "heredoc_end" | "file_descriptor"
        ) {
            // expected structural tokens
        } else {
            // SECURITY: a pipeline / command / file_redirect / && after the
            // delimiter on the same line is a child here. Fail closed.
            return Err(too_complex(child));
        }
    }

    let is_quoted = start_text.is_some_and(|start_text| {
        (start_text.starts_with('\'') && start_text.ends_with('\''))
            || (start_text.starts_with('"') && start_text.ends_with('"'))
            || start_text.starts_with('\\')
    });

    if !is_quoted {
        return Err(ParseForSecurityResult::TooComplex {
            reason: "Heredoc with unquoted delimiter undergoes shell expansion".to_string(),
            node_type: Some("heredoc_redirect".to_string()),
            depth_exceeded: false,
        });
    }

    if let Some(body) = body {
        for child in &body.children {
            if child.r#type != "heredoc_content" {
                return Err(too_complex(child));
            }
        }
    }
    Ok(())
}

/// Maps to: CC `ast.ts:1211-1230` `walkHerestringRedirect`. The content
/// becomes stdin; it must be statically resolvable, and is discarded.
fn walk_herestring_redirect(
    node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<(), ParseForSecurityResult> {
    for child in &node.children {
        if child.r#type == "<<<" {
            continue;
        }
        let content = walk_argument(child, inner_commands, var_scope)?;
        // The content stays in .text; checkSemantics' NEWLINE_HASH invariant
        // must still hold.
        if NEWLINE_HASH_RE.find(&content).is_some() {
            return Err(too_complex(child));
        }
    }
    Ok(())
}

/// Maps to: CC `ast.ts:1237-1363` `walkCommand`. CC returns
/// `{kind: 'simple', commands: [command]}` or an error; here `Ok(command)`
/// or `Err`.
fn walk_command(
    node: &Node<'_>,
    extra_redirects: Vec<Redirect>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<SimpleCommand, ParseForSecurityResult> {
    static SIMPLE_EXPANSION_IN_TEXT_RE: LazyLock<regress::Regex> = js_regex!(r"\$[A-Za-z_]");
    static NEEDS_QUOTING_RE: LazyLock<regress::Regex> =
        js_regex!(r#"["'\\ \t\n$`;|&<>(){}*?[\]~#]"#);
    let mut argv = Vec::new();
    let mut env_vars = Vec::new();
    let mut redirects = extra_redirects;

    for child in &node.children {
        match child.r#type {
            "variable_assignment" => {
                let ev = walk_variable_assignment(child, inner_commands, var_scope)?;
                // SECURITY: env-prefix assignments are command-local; not
                // added to varScope.
                env_vars.push(EnvironmentVariable {
                    name: ev.name,
                    value: ev.value,
                });
            }
            "command_name" => {
                let arg = walk_argument(
                    child.children.first().unwrap_or(child),
                    inner_commands,
                    var_scope,
                )?;
                argv.push(arg);
            }
            "word"
            | "number"
            | "raw_string"
            | "string"
            | "concatenation"
            | "arithmetic_expansion" => {
                let arg = walk_argument(child, inner_commands, var_scope)?;
                argv.push(arg);
            }
            // command_substitution as a BARE argument is intentionally NOT
            // handled: its output IS the argument (`cd $(echo /etc)`).
            "simple_expansion" => {
                // Bare `$VAR` as an argument.
                let v = resolve_simple_expansion(child, var_scope, false)?;
                argv.push(v);
            }
            "file_redirect" => {
                let r = walk_file_redirect(child, inner_commands, var_scope)?;
                redirects.push(r);
            }
            "herestring_redirect" => {
                // `cmd <<< "content"` — content is stdin, not argv.
                walk_herestring_redirect(child, inner_commands, var_scope)?;
            }
            _ => return Err(too_complex(child)),
        }
    }

    // SECURITY: .text is re-tokenized downstream for rule matching. When a
    // $VAR was resolved into argv, or the text holds a newline (line
    // continuations, heredoc-body leakage), rebuild it from argv, each
    // argument shell-escaped.
    let text = if SIMPLE_EXPANSION_IN_TEXT_RE.find(node.text).is_some() || node.text.contains('\n')
    {
        argv.iter()
            .map(|a| {
                if a.is_empty() || NEEDS_QUOTING_RE.find(a).is_some() {
                    format!("'{}'", a.replace('\'', "'\\''"))
                } else {
                    a.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        node.text.to_string()
    };
    Ok(SimpleCommand {
        argv,
        env_vars,
        redirects,
        text,
    })
}

/// Maps to: CC `ast.ts:1374-1393` `collectCommandSubstitution`. Vars set
/// before the $() are visible inside, vars set inside don't leak out.
fn collect_command_substitution(
    cs_node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<(), ParseForSecurityResult> {
    let mut inner_scope = var_scope.clone();
    // command_substitution children: `$(` or `` ` ``, inner statement(s), `)`
    for child in &cs_node.children {
        if child.r#type == "$(" || child.r#type == "`" || child.r#type == ")" {
            continue;
        }
        collect_commands(child, inner_commands, &mut inner_scope)?;
    }
    Ok(())
}

/// Maps to: CC `ast.ts:1399-1491` `walkArgument`, the argument-position
/// allowlist. CC also takes `null` (`'Null argument node'`); every caller
/// passes a node.
fn walk_argument(
    node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<String, ParseForSecurityResult> {
    let _depth = WalkDepth::enter()?;
    match node.r#type {
        "word" => {
            // Unescape backslash sequences (bash quote removal).
            if BRACE_EXPANSION_RE.find(node.text).is_some() {
                return Err(ParseForSecurityResult::TooComplex {
                    reason: "Word contains brace expansion syntax".to_string(),
                    node_type: Some("word".to_string()),
                    depth_exceeded: false,
                });
            }
            Ok(unescape_backslashes(node.text))
        }

        "number" => {
            // SECURITY: `NN#<expansion>` is a number node with the expansion
            // as a child.
            if let Some(first) = node.children.first() {
                return Err(ParseForSecurityResult::TooComplex {
                    reason: "Number node contains expansion (NN# arithmetic base syntax)"
                        .to_string(),
                    node_type: Some(first.r#type.to_string()),
                    depth_exceeded: false,
                });
            }
            Ok(node.text.to_string())
        }

        "raw_string" => Ok(strip_raw_string(node.text)),

        "string" => walk_string(node, inner_commands, var_scope),

        "concatenation" => {
            if BRACE_EXPANSION_RE.find(node.text).is_some() {
                return Err(ParseForSecurityResult::TooComplex {
                    reason: "Brace expansion".to_string(),
                    node_type: Some("concatenation".to_string()),
                    depth_exceeded: false,
                });
            }
            let mut result = String::new();
            for child in &node.children {
                let part = walk_argument(child, inner_commands, var_scope)?;
                result.push_str(&part);
            }
            Ok(result)
        }

        "arithmetic_expansion" => {
            walk_arithmetic(node)?;
            Ok(node.text.to_string())
        }

        // `$VAR` inside a concatenation: the whole concat IS the arg.
        "simple_expansion" => resolve_simple_expansion(node, var_scope, false),

        // command_substitution at arg position is intentionally NOT handled.
        _ => Err(too_complex(node)),
    }
}

/// Maps to: CC `ast.ts:1508-1652` `walkString`: the literal content of a
/// double-quoted string. A newline the children leave out is the index gap
/// between two children, which becomes one `\n` per byte.
fn walk_string(
    node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<String, ParseForSecurityResult> {
    let mut result = String::new();
    let mut cursor: Option<usize> = None;
    // SECURITY: a string that is ONLY a runtime-unknown placeholder
    // (`"$(cmd)"`, `"$VAR"` holding an unknown value) would pass path
    // validation as a cwd-relative name; mixed with literal content it is safe.
    let mut saw_dynamic_placeholder = false;
    let mut saw_literal_content = false;
    for child in &node.children {
        // Index gap between this child and the previous one = dropped
        // newline(s); none before the first child, none before a `"`.
        if let Some(previous) = cursor
            && child.start_index > previous
            && child.r#type != "\""
        {
            result.push_str(&"\n".repeat(child.start_index - previous));
            saw_literal_content = true;
        }
        cursor = Some(child.end_index);
        match child.r#type {
            "\"" => {
                // Reset cursor after opening quote so the gap between `"` and
                // the first content child is captured.
                cursor = Some(child.end_index);
            }
            "string_content" => {
                // Inside "...", a backslash only escapes $ ` " \.
                result.push_str(&unescape_double_quoted(child.text));
                saw_literal_content = true;
            }
            DOLLAR => {
                // A bare dollar sign before closing quote or a non-name char
                // is literal in bash.
                result.push_str(DOLLAR);
                saw_literal_content = true;
            }
            "command_substitution" => {
                // Carve-out: `$(cat <<'EOF' ... EOF)` is a known static
                // string, its body.
                match extract_safe_cat_heredoc(child) {
                    Some(SafeCatHeredoc::Dangerous) => return Err(too_complex(child)),
                    Some(SafeCatHeredoc::Body(heredoc_body)) => {
                        // SECURITY: the body IS the substitution result
                        // (trailing newlines trimmed, as $() does). A body with
                        // internal newlines cannot be a path and is dropped; a
                        // single-line one goes into argv.
                        let trimmed = heredoc_body.trim_end_matches('\n');
                        if trimmed.contains('\n') {
                            saw_literal_content = true;
                            continue;
                        }
                        result.push_str(trimmed);
                        saw_literal_content = true;
                        continue;
                    }
                    None => {}
                }
                // General $() inside "...": the inner commands become
                // subcommands; the outer argv gets a placeholder.
                collect_command_substitution(child, inner_commands, var_scope)?;
                result.push_str(CMDSUB_PLACEHOLDER);
                saw_dynamic_placeholder = true;
            }
            "simple_expansion" => {
                // `$VAR` inside "...". Tracked/safe vars resolve.
                let v = resolve_simple_expansion(child, var_scope, true)?;
                if v == VAR_PLACEHOLDER {
                    saw_dynamic_placeholder = true;
                } else {
                    saw_literal_content = true;
                }
                result.push_str(&v);
            }
            "arithmetic_expansion" => {
                walk_arithmetic(child)?;
                result.push_str(child.text);
                // Validated to be literal-numeric — static content.
                saw_literal_content = true;
            }
            // expansion (${...}) inside "..."
            _ => return Err(too_complex(child)),
        }
    }
    // SECURITY: Reject solo-placeholder strings.
    if saw_dynamic_placeholder && !saw_literal_content {
        return Err(too_complex(node));
    }
    // SECURITY: a double-quoted string holding ONLY whitespace has no
    // content child; bash sees the whitespace where `result` is "". Genuine
    // `""` has text.length == 2.
    if !saw_literal_content && !saw_dynamic_placeholder && node.text.encode_utf16().count() > 2 {
        return Err(too_complex(node));
    }
    Ok(result)
}

/// CC `child.text.replace(/\\([$`"\\])/g, '$1')` (`ast.ts:1552`).
fn unescape_double_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && matches!(next, '$' | '`' | '"' | '\\')
        {
            out.push(next);
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Maps to: CC `ast.ts:1659-1660` `ARITH_LEAF_RE`.
static ARITH_LEAF_RE: LazyLock<regress::Regex> = js_regex!(
    r"^(?:[0-9]+|0[xX][0-9a-fA-F]+|[0-9]+#[0-9a-zA-Z]+|[-+*/%^&|~!<>=?:(),]+|<<|>>|\*\*|&&|\|\||[<>=!]=|\$\(\(|\)\))$"
);

/// Maps to: CC `ast.ts:1675-1702` `walkArithmetic`. Only literal numeric
/// expressions: bash arithmetic recursively evaluates variable values.
fn walk_arithmetic(node: &Node<'_>) -> Result<(), ParseForSecurityResult> {
    let _depth = WalkDepth::enter()?;
    for child in &node.children {
        if child.children.is_empty() {
            if ARITH_LEAF_RE.find(child.text).is_none() {
                return Err(ParseForSecurityResult::TooComplex {
                    reason: format!(
                        "Arithmetic expansion references variable or non-literal: {}",
                        child.text
                    ),
                    node_type: Some("arithmetic_expansion".to_string()),
                    depth_exceeded: false,
                });
            }
            continue;
        }
        match child.r#type {
            "binary_expression"
            | "unary_expression"
            | "ternary_expression"
            | "parenthesized_expression" => walk_arithmetic(child)?,
            _ => return Err(too_complex(child)),
        }
    }
    Ok(())
}

/// CC `extractSafeCatHeredoc`'s non-null results, `string | 'DANGEROUS'`.
enum SafeCatHeredoc<'a> {
    Body(&'a str),
    Dangerous,
}

/// Maps to: CC `ast.ts:1721-1775` `extractSafeCatHeredoc`: the heredoc body
/// if the substitution is exactly `$(cat <<'DELIM'...DELIM)`, otherwise
/// `None`.
fn extract_safe_cat_heredoc<'a>(sub_node: &Node<'a>) -> Option<SafeCatHeredoc<'a>> {
    // Expect exactly: $( + one redirected_statement + )
    let mut stmt: Option<&Node<'a>> = None;
    for child in &sub_node.children {
        if child.r#type == "$(" || child.r#type == ")" {
            continue;
        }
        if child.r#type == "redirected_statement" && stmt.is_none() {
            stmt = Some(child);
        } else {
            return None;
        }
    }
    let stmt = stmt?;

    // redirected_statement must be: command(cat) + heredoc_redirect (quoted)
    let mut saw_cat = false;
    let mut body: Option<&'a str> = None;
    for child in &stmt.children {
        if child.r#type == "command" {
            // Must be bare `cat` — no args, no env vars
            let [name_node] = child.children.as_slice() else {
                return None;
            };
            if name_node.r#type != "command_name" || name_node.text != "cat" {
                return None;
            }
            saw_cat = true;
        } else if child.r#type == "heredoc_redirect" {
            // Quoted delimiter, body is pure text.
            if walk_heredoc_redirect(child).is_err() {
                return None;
            }
            for hc in &child.children {
                if hc.r#type == "heredoc_body" {
                    body = Some(hc.text);
                }
            }
        } else {
            return None;
        }
    }

    let body = body.filter(|_| saw_cat)?;
    // SECURITY: the body becomes the outer argv value, which checkSemantics
    // never sees; a distinct sentinel lets the caller reject instead of
    // falling through to collectCommandSubstitution.
    if PROC_ENVIRON_RE.find(body).is_some() {
        return Some(SafeCatHeredoc::Dangerous);
    }
    if JQ_SYSTEM_RE.find(body).is_some() {
        return Some(SafeCatHeredoc::Dangerous);
    }
    Some(SafeCatHeredoc::Body(body))
}

/// CC `walkVariableAssignment`'s success value (`ast.ts:1781`).
struct VariableAssignment {
    name: String,
    value: String,
    is_append: bool,
}

/// Maps to: CC `ast.ts:1777-1922` `walkVariableAssignment`.
fn walk_variable_assignment(
    node: &Node<'_>,
    inner_commands: &mut Vec<SimpleCommand>,
    var_scope: &HashMap<String, String>,
) -> Result<VariableAssignment, ParseForSecurityResult> {
    static VARIABLE_NAME_RE: LazyLock<regress::Regex> = js_regex!(r"^[A-Za-z_][A-Za-z0-9_]*$");
    static PS4_REFERENCE_RE: LazyLock<regress::Regex> = js_regex!(r"\$\{[A-Za-z_][A-Za-z0-9_]*\}");
    static PS4_SAFE_CHARSET_RE: LazyLock<regress::Regex> = js_regex!(r"^[A-Za-z0-9 _+:./=[\]-]*$");
    let mut name: Option<&str> = None;
    let mut value = String::new();
    let mut is_append = false;

    for child in &node.children {
        if child.r#type == "variable_name" {
            name = Some(child.text);
        } else if child.r#type == "=" || child.r#type == "+=" {
            is_append = child.r#type == "+=";
            continue;
        } else if child.r#type == "command_substitution" {
            // $() as the variable's value: the inner command IS checked; the
            // variable just holds its output.
            collect_command_substitution(child, inner_commands, var_scope)?;
            value = CMDSUB_PLACEHOLDER.to_string();
        } else if child.r#type == "simple_expansion" {
            // `VAR=$OTHER` — assignment RHS does NOT word-split or glob, so
            // resolve as if inside a string.
            value = resolve_simple_expansion(child, var_scope, true)?;
        } else {
            value = walk_argument(child, inner_commands, var_scope)?;
        }
    }

    let too_complex_assignment = |reason: String| ParseForSecurityResult::TooComplex {
        reason,
        node_type: Some("variable_assignment".to_string()),
        depth_exceeded: false,
    };
    let Some(name) = name else {
        return Err(too_complex_assignment(
            "Variable assignment without name".to_string(),
        ));
    };
    // SECURITY: bash runs an assignment with an invalid name as a COMMAND.
    if VARIABLE_NAME_RE.find(name).is_none() {
        return Err(too_complex_assignment(format!(
            "Invalid variable name (bash treats as command): {name}"
        )));
    }
    // SECURITY: IFS changes word splitting for later unquoted expansions.
    if name == "IFS" {
        return Err(too_complex_assignment(
            "IFS assignment changes word-splitting — cannot model statically".to_string(),
        ));
    }
    // SECURITY: PS4 is expanded on every traced command after `set -x`.
    // Allowlist: no `+=`, no placeholders, ${identifier} refs plus
    // [A-Za-z0-9 _+:.\/=[\]-].
    if name == "PS4" {
        if is_append {
            return Err(too_complex_assignment(
                "PS4 += cannot be statically verified — combine into a single PS4= assignment"
                    .to_string(),
            ));
        }
        if contains_any_placeholder(&value) {
            return Err(too_complex_assignment(
                "PS4 value derived from cmdsub/variable — runtime unknowable".to_string(),
            ));
        }
        let mut without_refs = String::with_capacity(value.len());
        let mut last = 0;
        for reference in PS4_REFERENCE_RE.find_iter(&value) {
            without_refs.push_str(&value[last..reference.start()]);
            last = reference.end();
        }
        without_refs.push_str(&value[last..]);
        if PS4_SAFE_CHARSET_RE.find(&without_refs).is_none() {
            return Err(too_complex_assignment(
                "PS4 value outside safe charset — only ${VAR} refs and [A-Za-z0-9 _+:.=/[]-] allowed"
                    .to_string(),
            ));
        }
    }
    // SECURITY: bash expands `~` in an assignment value at assignment time.
    if value.contains('~') {
        return Err(too_complex_assignment(
            "Tilde in assignment value — bash may expand at assignment time".to_string(),
        ));
    }
    Ok(VariableAssignment {
        name: name.to_string(),
        value,
        is_append,
    })
}

/// Maps to: CC `ast.ts:1937-2008` `resolveSimpleExpansion`. Tracked literal
/// values are returned directly so downstream path validation sees them;
/// unknown values resolve only inside strings.
fn resolve_simple_expansion(
    node: &Node<'_>,
    var_scope: &HashMap<String, String>,
    inside_string: bool,
) -> Result<String, ParseForSecurityResult> {
    static DIGITS_RE: LazyLock<regress::Regex> = js_regex!(r"^[0-9]+$");
    let mut var_name: Option<&str> = None;
    let mut is_special = false;
    for c in &node.children {
        if c.r#type == "variable_name" {
            var_name = Some(c.text);
            break;
        }
        if c.r#type == "special_variable_name" {
            var_name = Some(c.text);
            is_special = true;
            break;
        }
    }
    let Some(var_name) = var_name else {
        return Err(too_complex(node));
    };
    if let Some(tracked_value) = var_scope.get(var_name) {
        if contains_any_placeholder(tracked_value) {
            // Non-literal: bare → reject, inside string → VAR_PLACEHOLDER.
            if !inside_string {
                return Err(too_complex(node));
            }
            return Ok(VAR_PLACEHOLDER.to_string());
        }
        // SECURITY: a bare arg word-splits and glob-expands; an empty one
        // disappears.
        if !inside_string {
            if tracked_value.is_empty() {
                return Err(too_complex(node));
            }
            if BARE_VAR_UNSAFE_RE.find(tracked_value).is_some() {
                return Err(too_complex(node));
            }
        }
        return Ok(tracked_value.clone());
    }
    // SAFE_ENV_VARS + special vars: value unknown, only safe inside a string.
    if inside_string {
        if SAFE_ENV_VARS.contains(&var_name) {
            return Ok(VAR_PLACEHOLDER.to_string());
        }
        if is_special
            && (SPECIAL_VAR_NAMES.contains(&var_name) || DIGITS_RE.find(var_name).is_some())
        {
            return Ok(VAR_PLACEHOLDER.to_string());
        }
    }
    Err(too_complex(node))
}

/// Maps to: CC `ast.ts:2017-2027` `applyVarToScope`. SECURITY: a placeholder
/// on either side of `+=` makes the result non-literal.
fn apply_var_to_scope(var_scope: &mut HashMap<String, String>, ev: &VariableAssignment) {
    let existing = var_scope.get(&ev.name).map_or("", String::as_str);
    let combined = if ev.is_append {
        format!("{existing}{}", ev.value)
    } else {
        ev.value.clone()
    };
    let value = if contains_any_placeholder(&combined) {
        VAR_PLACEHOLDER.to_string()
    } else {
        combined
    };
    var_scope.insert(ev.name.clone(), value);
}

/// Maps to: CC `ast.ts:2029-2031` `stripRawString`, `text.slice(1, -1)` on
/// UTF-16 code units. A raw string the parser left unclosed can end in half
/// of a surrogate pair there; that half becomes U+FFFD.
fn strip_raw_string(text: &str) -> String {
    let units = text.encode_utf16().collect::<Vec<_>>();
    if units.len() <= 2 {
        return String::new();
    }
    String::from_utf16_lossy(&units[1..units.len() - 1])
}

/// Maps to: CC `ast.ts:2033-2041` `tooComplex`.
fn too_complex(node: &Node<'_>) -> ParseForSecurityResult {
    let reason = if node.r#type == "ERROR" {
        "Parse error".to_string()
    } else if DANGEROUS_TYPES.contains(&node.r#type) {
        format!("Contains {}", node.r#type)
    } else {
        format!("Unhandled node type: {}", node.r#type)
    };
    ParseForSecurityResult::TooComplex {
        reason,
        node_type: Some(node.r#type.to_string()),
        depth_exceeded: false,
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Post-argv semantic checks: is the resulting argv dangerous in ways that
// don't involve parsing?
// ────────────────────────────────────────────────────────────────────────────

/// Maps to: CC `ast.ts:2060-2078` `ZSH_DANGEROUS_BUILTINS`.
const ZSH_DANGEROUS_BUILTINS: [&str; 17] = [
    "zmodload", "emulate", "sysopen", "sysread", "syswrite", "sysseek", "zpty", "ztcp", "zsocket",
    "zf_rm", "zf_mv", "zf_ln", "zf_chmod", "zf_chown", "zf_mkdir", "zf_rmdir", "zf_chgrp",
];

/// Maps to: CC `ast.ts:2086-2134` `EVAL_LIKE_BUILTINS`.
const EVAL_LIKE_BUILTINS: [&str; 20] = [
    "eval",
    "source",
    ".",
    "exec",
    "command",
    "builtin",
    "fc",
    "coproc",
    "noglob",
    "nocorrect",
    "trap",
    "enable",
    "mapfile",
    "readarray",
    "hash",
    "bind",
    "complete",
    "compgen",
    "alias",
    "let",
];

/// Maps to: CC `ast.ts:2143-2155` `SUBSCRIPT_EVAL_FLAGS`, builtin name → the
/// flags whose next argument is a NAME, in CC's set order.
fn subscript_eval_flags(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "test" | "[" | "[[" => Some(&["-v", "-R"]),
        "printf" => Some(&["-v"]),
        "read" => Some(&["-a"]),
        "unset" => Some(&["-v"]),
        "wait" => Some(&["-p"]),
        _ => None,
    }
}

/// Maps to: CC `ast.ts:2169` `TEST_ARITH_CMP_OPS`.
const TEST_ARITH_CMP_OPS: [&str; 6] = ["-eq", "-ne", "-lt", "-le", "-gt", "-ge"];

/// Maps to: CC `ast.ts:2182` `BARE_SUBSCRIPT_NAME_BUILTINS`.
const BARE_SUBSCRIPT_NAME_BUILTINS: [&str; 2] = ["read", "unset"];

/// Maps to: CC `ast.ts:2189` `READ_DATA_FLAGS`.
const READ_DATA_FLAGS: [&str; 7] = ["-p", "-d", "-n", "-N", "-t", "-u", "-i"];

/// Maps to: CC `ast.ts:2197` `PROC_ENVIRON_RE`.
static PROC_ENVIRON_RE: LazyLock<regress::Regex> = js_regex!(r"\/proc\/.*\/environ");

/// Maps to: CC `ast.ts:2204` `NEWLINE_HASH_RE`.
static NEWLINE_HASH_RE: LazyLock<regress::Regex> = js_regex!(r"\n[ \t]*#");

/// CC `/\bsystem\s*\(/` (`ast.ts:1773`, `:2596`).
static JQ_SYSTEM_RE: LazyLock<regress::Regex> = js_regex!(r"\bsystem\s*\(");

/// Maps to: CC `ast.ts:2206` `SemanticCheckResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemanticCheckResult {
    Ok,
    Unsafe { reason: String },
}

/// Maps to: CC `ast.ts:2213-2679` `checkSemantics`. Returns the first
/// failure. CC's `a[i]` as a condition (`a[i + 1] && …`) is
/// `a.get(i).map(String::as_str).truthy()` (L1 `JS string truthiness`): an
/// empty argument is falsy.
pub fn check_semantics(commands: &[SimpleCommand]) -> SemanticCheckResult {
    static TIMEOUT_FUSED_LONG_RE: LazyLock<regress::Regex> =
        js_regex!(r"^--(?:kill-after|signal)=[A-Za-z0-9_.+-]+$");
    static TIMEOUT_VALUE_RE: LazyLock<regress::Regex> = js_regex!(r"^[A-Za-z0-9_.+-]+$");
    static TIMEOUT_FUSED_SHORT_RE: LazyLock<regress::Regex> = js_regex!(r"^-[ks][A-Za-z0-9_.+-]+$");
    static TIMEOUT_DURATION_RE: LazyLock<regress::Regex> = js_regex!(r"^\d+(?:\.\d+)?[smhd]?$");
    static NICE_N_RE: LazyLock<regress::Regex> = js_regex!(r"^-?\d+$");
    static NICE_LEGACY_RE: LazyLock<regress::Regex> = js_regex!(r"^-\d+$");
    static NICE_EXPANSION_RE: LazyLock<regress::Regex> = js_regex!(r"[$(`]");
    static JQ_DANGEROUS_FLAG_RE: LazyLock<regress::Regex> = js_regex!(
        r"^(?:-[fL](?:$|[^A-Za-z])|--(?:from-file|rawfile|slurpfile|library-path)(?:$|=))"
    );
    static FC_EDIT_OR_SUBSTITUTE_RE: LazyLock<regress::Regex> = js_regex!(r"^-[^-]*[es]");
    static COMPGEN_EXEC_RE: LazyLock<regress::Regex> = js_regex!(r"^-[^-]*[CFW]");
    let unsafe_reason = |reason: String| SemanticCheckResult::Unsafe { reason };
    let js_length = |s: &str| s.encode_utf16().count();

    for cmd in commands {
        // Strip safe wrapper commands (nohup, time, timeout N, nice -n N, env,
        // stdbuf) so the wrapped command is checked.
        let mut a: &[String] = &cmd.argv;
        loop {
            match a.first().map(String::as_str) {
                Some("time" | "nohup") => a = &a[1..],
                Some("timeout") => {
                    // SECURITY: known short flags handled, fail closed on any
                    // unrecognized flag.
                    let mut i = 1;
                    while i < a.len() {
                        let arg = a[i].as_str();
                        if matches!(arg, "--foreground" | "--preserve-status" | "--verbose") {
                            i += 1; // known no-value long flags
                        } else if TIMEOUT_FUSED_LONG_RE.find(arg).is_some() {
                            i += 1; // --kill-after=5, --signal=TERM
                        } else if (arg == "--kill-after" || arg == "--signal")
                            && a.get(i + 1)
                                .map(String::as_str)
                                .truthy()
                                .is_some_and(|value| TIMEOUT_VALUE_RE.find(value).is_some())
                        {
                            i += 2; // --kill-after 5, --signal TERM
                        } else if arg.starts_with("--") {
                            return unsafe_reason(format!(
                                "timeout with {arg} flag cannot be statically analyzed"
                            ));
                        } else if arg == "-v" {
                            i += 1; // --verbose, no argument
                        } else if (arg == "-k" || arg == "-s")
                            && a.get(i + 1)
                                .map(String::as_str)
                                .truthy()
                                .is_some_and(|value| TIMEOUT_VALUE_RE.find(value).is_some())
                        {
                            i += 2; // -k DURATION / -s SIGNAL
                        } else if TIMEOUT_FUSED_SHORT_RE.find(arg).is_some() {
                            i += 1; // fused: -k5, -sTERM
                        } else if arg.starts_with('-') {
                            return unsafe_reason(format!(
                                "timeout with {arg} flag cannot be statically analyzed"
                            ));
                        } else {
                            break; // non-flag — should be the duration
                        }
                    }
                    match a.get(i).map(String::as_str).truthy() {
                        Some(duration) if TIMEOUT_DURATION_RE.find(duration).is_some() => {
                            a = &a[i + 1..];
                        }
                        // SECURITY: GNU timeout accepts `.5`, `+5`, `5e-1`,
                        // `inf`…; fail closed.
                        Some(duration) => {
                            return unsafe_reason(format!(
                                "timeout duration '{duration}' cannot be statically analyzed"
                            ));
                        }
                        None => break, // no more args — `timeout` alone, inert
                    }
                }
                Some("nice") => {
                    if a.get(1).is_some_and(|arg| arg == "-n")
                        && a.get(2)
                            .map(String::as_str)
                            .truthy()
                            .is_some_and(|arg| NICE_N_RE.find(arg).is_some())
                    {
                        a = &a[3..];
                    } else if a
                        .get(1)
                        .map(String::as_str)
                        .truthy()
                        .is_some_and(|arg| NICE_LEGACY_RE.find(arg).is_some())
                    {
                        a = &a[2..]; // `nice -10 cmd`
                    } else if let Some(arg) = a.get(1).map(String::as_str).truthy()
                        && NICE_EXPANSION_RE.find(arg).is_some()
                    {
                        // SECURITY: `nice $((0-5)) jq ...`: bash expands it to
                        // '-5' and execs jq. Fail closed.
                        return unsafe_reason(format!(
                            "nice argument '{arg}' contains expansion — cannot statically determine wrapped command"
                        ));
                    } else {
                        a = &a[1..]; // bare `nice cmd`
                    }
                }
                Some("env") => {
                    // SECURITY: -S, -C, -P and any other flag reject.
                    let mut i = 1;
                    while i < a.len() {
                        let arg = a[i].as_str();
                        if arg.contains('=') && !arg.starts_with('-') {
                            i += 1; // VAR=val assignment
                        } else if matches!(arg, "-i" | "-0" | "-v") {
                            i += 1; // flags with no argument
                        } else if arg == "-u" && a.get(i + 1).map(String::as_str).truthy().is_some()
                        {
                            i += 2; // -u NAME unsets; takes one arg
                        } else if arg.starts_with('-') {
                            return unsafe_reason(format!(
                                "env with {arg} flag cannot be statically analyzed"
                            ));
                        } else {
                            break; // the wrapped command
                        }
                    }
                    if i < a.len() {
                        a = &a[i..];
                    } else {
                        break; // `env` alone — inert, name='env'
                    }
                }
                Some("stdbuf") => {
                    // SECURITY: iterate all known flag forms, fail closed on
                    // any unknown flag.
                    let mut i = 1;
                    while i < a.len() {
                        let arg = a[i].as_str();
                        if STDBUF_SHORT_SEP_RE.find(arg).is_some()
                            && a.get(i + 1).map(String::as_str).truthy().is_some()
                        {
                            i += 2; // -o MODE (space-separated)
                        } else if STDBUF_SHORT_FUSED_RE.find(arg).is_some() {
                            i += 1; // -o0 (fused)
                        } else if STDBUF_LONG_RE.find(arg).is_some() {
                            i += 1; // --output=MODE (fused long)
                        } else if arg.starts_with('-') {
                            return unsafe_reason(format!(
                                "stdbuf with {arg} flag cannot be statically analyzed"
                            ));
                        } else {
                            break; // the wrapped command
                        }
                    }
                    if i > 1 && i < a.len() {
                        a = &a[i..];
                    } else {
                        break; // `stdbuf` with no flags or no wrapped cmd — inert
                    }
                }
                _ => break,
            }
        }
        let Some(name) = a.first().map(String::as_str) else {
            continue;
        };

        // SECURITY: an unquoted empty expansion at command position is
        // dropped by bash, which then runs the next word.
        if name.is_empty() {
            return unsafe_reason(
                "Empty command name — argv[0] may not reflect what bash runs".to_string(),
            );
        }

        // Defense-in-depth: a placeholder argv[0] is a runtime-determined command.
        if name.contains(CMDSUB_PLACEHOLDER) || name.contains(VAR_PLACEHOLDER) {
            return unsafe_reason(
                "Command name is runtime-determined (placeholder argv[0])".to_string(),
            );
        }

        // argv[0] starts with an operator/flag: a fragment, not a command.
        if name.starts_with('-') || name.starts_with('|') || name.starts_with('&') {
            return unsafe_reason("Command appears to be an incomplete fragment".to_string());
        }

        // DEVIATION: CC reads `SUBSCRIPT_EVAL_FLAGS[name]` from a plain
        // object (`ast.ts:2428`), so a name `Object.prototype` carries
        // (`toString`, `constructor`, `__proto__`, ...) yields a function or
        // object rather than `undefined`, and `dangerFlags.has(arg)` throws a
        // TypeError on the first argument. hasPermissionsToUseTool catches it
        // and asks with no reason. Asking here gives the same outcome in every
        // mode instead of checking the command as an ordinary one.
        if a.len() > 1 && crate::utils::bash::shell_quote::is_object_prototype_key(name) {
            return unsafe_reason(format!(
                "'{name}' cannot be checked for array-subscript flags"
            ));
        }

        // SECURITY: builtins that re-parse a NAME operand and arithmetically
        // evaluate `arr[EXPR]` in it, separate and fused forms.
        if let Some(danger_flags) = subscript_eval_flags(name) {
            for i in 1..a.len() {
                let arg = a[i].as_str();
                let next_has_subscript = a.get(i + 1).is_some_and(|next| next.contains('['));
                // Separate form: `-v` then NAME in next arg.
                if danger_flags.contains(&arg) && next_has_subscript {
                    return unsafe_reason(format!(
                        "'{name} {arg}' operand contains array subscript — bash evaluates $(cmd) in subscripts"
                    ));
                }
                // Combined short flags: `-ra` is `-r -a`.
                if js_length(arg) > 2
                    && arg.starts_with('-')
                    && !arg[1..].starts_with('-')
                    && !arg.contains('[')
                {
                    for flag in danger_flags {
                        if flag.len() == 2 && arg.contains(&flag[1..]) && next_has_subscript {
                            return unsafe_reason(format!(
                                "'{name} {flag}' (combined in '{arg}') operand contains array subscript — bash evaluates $(cmd) in subscripts"
                            ));
                        }
                    }
                }
                // Fused form: `-vNAME` in one arg.
                for flag in danger_flags {
                    if flag.len() == 2
                        && arg.starts_with(flag)
                        && js_length(arg) > 2
                        && arg.contains('[')
                    {
                        return unsafe_reason(format!(
                            "'{name} {flag}' (fused) operand contains array subscript — bash evaluates $(cmd) in subscripts"
                        ));
                    }
                }
            }
        }

        // SECURITY: `[[ ARG OP ARG ]]` with an arithmetic comparison evaluates
        // BOTH operands arithmetically.
        if name == "[[" {
            // i starts at 2: a binary op can't appear before index 2.
            for i in 2..a.len() {
                if !TEST_ARITH_CMP_OPS.contains(&a[i].as_str()) {
                    continue;
                }
                if a[i - 1].contains('[') || a.get(i + 1).is_some_and(|next| next.contains('[')) {
                    return unsafe_reason(format!(
                        "'[[ ... {} ... ]]' operand contains array subscript — bash arithmetically evaluates $(cmd) in subscripts",
                        a[i]
                    ));
                }
            }
        }

        // SECURITY: `read`/`unset` treat EVERY bare positional as a NAME.
        // Operands of read's data-taking flags are skipped.
        if BARE_SUBSCRIPT_NAME_BUILTINS.contains(&name) {
            let mut skip_next = false;
            for arg in &a[1..] {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if arg.starts_with('-') {
                    if name == "read" {
                        if READ_DATA_FLAGS.contains(&arg.as_str()) {
                            skip_next = true;
                        } else if js_length(arg) > 2 && !arg[1..].starts_with('-') {
                            // Combined short flag like `-rp`: the first
                            // data-flag char takes the rest of the arg, or the
                            // next arg when it is last.
                            let flag_chars = arg.chars().skip(1).collect::<Vec<_>>();
                            for (j, c) in flag_chars.iter().enumerate() {
                                if READ_DATA_FLAGS.contains(&format!("-{c}").as_str()) {
                                    if j + 1 == flag_chars.len() {
                                        skip_next = true;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    continue;
                }
                if arg.contains('[') {
                    return unsafe_reason(format!(
                        "'{name}' positional NAME '{arg}' contains array subscript — bash evaluates $(cmd) in subscripts"
                    ));
                }
            }
        }

        // SECURITY: shell reserved keywords as argv[0] indicate a mis-parse.
        if SHELL_KEYWORDS.contains(&name) {
            return unsafe_reason(format!(
                "Shell keyword '{name}' as command name — tree-sitter mis-parse"
            ));
        }

        // Newline followed by `#` in argv, env var values or redirect targets:
        // downstream re-tokenizes .text line by line.
        for arg in &cmd.argv {
            if arg.contains('\n') && NEWLINE_HASH_RE.find(arg).is_some() {
                return unsafe_reason(
                    "Newline followed by # inside a quoted argument can hide arguments from path validation"
                        .to_string(),
                );
            }
        }
        for ev in &cmd.env_vars {
            if ev.value.contains('\n') && NEWLINE_HASH_RE.find(&ev.value).is_some() {
                return unsafe_reason(
                    "Newline followed by # inside an env var value can hide arguments from path validation"
                        .to_string(),
                );
            }
        }
        for r in &cmd.redirects {
            if r.target.contains('\n') && NEWLINE_HASH_RE.find(&r.target).is_some() {
                return unsafe_reason(
                    "Newline followed by # inside a redirect target can hide arguments from path validation"
                        .to_string(),
                );
            }
        }

        // jq's system() and file-reading flags (validateJqCommand's checks,
        // which the AST path never runs).
        if name == "jq" {
            for arg in a {
                if JQ_SYSTEM_RE.find(arg).is_some() {
                    return unsafe_reason(
                        "jq command contains system() function which executes arbitrary commands"
                            .to_string(),
                    );
                }
            }
            if a.iter().any(|arg| JQ_DANGEROUS_FLAG_RE.find(arg).is_some()) {
                return unsafe_reason(
                    "jq command contains dangerous flags that could execute code or read arbitrary files"
                        .to_string(),
                );
            }
        }

        if ZSH_DANGEROUS_BUILTINS.contains(&name) {
            return unsafe_reason(format!("Zsh builtin '{name}' can bypass security checks"));
        }

        if EVAL_LIKE_BUILTINS.contains(&name) {
            // `command -v foo` / `command -V foo` only print paths; `fc -l`
            // lists history; `compgen -c/-f/-v` only list completions.
            let command_query =
                name == "command" && a.get(1).is_some_and(|arg| arg == "-v" || arg == "-V");
            let fc_listing = name == "fc"
                && !a[1..]
                    .iter()
                    .any(|arg| FC_EDIT_OR_SUBSTITUTE_RE.find(arg).is_some());
            let compgen_listing =
                name == "compgen" && !a[1..].iter().any(|arg| COMPGEN_EXEC_RE.find(arg).is_some());
            if !command_query && !fc_listing && !compgen_listing {
                return unsafe_reason(format!("'{name}' evaluates arguments as shell code"));
            }
        }

        // /proc/*/environ exposes env vars (including secrets) of other processes.
        for arg in &cmd.argv {
            if arg.contains("/proc/") && PROC_ENVIRON_RE.find(arg).is_some() {
                return unsafe_reason(
                    "Accesses /proc/*/environ which may expose secrets".to_string(),
                );
            }
        }
        for r in &cmd.redirects {
            if r.target.contains("/proc/") && PROC_ENVIRON_RE.find(&r.target).is_some() {
                return unsafe_reason(
                    "Accesses /proc/*/environ which may expose secrets".to_string(),
                );
            }
        }
    }
    SemanticCheckResult::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn argvs(command: &str) -> Vec<Vec<String>> {
        match parse_for_security(command) {
            ParseForSecurityResult::Simple { commands } => {
                commands.into_iter().map(|command| command.argv).collect()
            }
            other => panic!("expected simple parse, got {other:?}"),
        }
    }

    /// A result as the oracle corpus records CC's: kind `s` with each
    /// command's argv, env vars, redirects (`[op, target, fd]`) and text, and
    /// `checkSemantics`'s reason or `null` as `m`; kind `t` with the reason
    /// and node type; kind `u`.
    fn oracle_shape(result: &ParseForSecurityResult) -> Value {
        match result {
            ParseForSecurityResult::Simple { commands } => json!({
                "k": "s",
                "c": commands.iter().map(|c| json!({
                    "a": c.argv,
                    "e": c.env_vars.iter().map(|v| json!([v.name, v.value])).collect::<Vec<_>>(),
                    "r": c.redirects.iter().map(|r| json!([r.op, r.target, r.fd])).collect::<Vec<_>>(),
                    "t": c.text,
                })).collect::<Vec<_>>(),
                "m": match check_semantics(commands) {
                    SemanticCheckResult::Ok => Value::Null,
                    SemanticCheckResult::Unsafe { reason } => json!(reason),
                },
            }),
            ParseForSecurityResult::TooComplex {
                reason, node_type, ..
            } => json!({ "k": "t", "r": reason, "n": node_type }),
            ParseForSecurityResult::ParseUnavailable => json!({ "k": "u" }),
        }
    }

    fn too_complex_shape(command: &str) -> (String, Option<String>) {
        match parse_for_security(command) {
            ParseForSecurityResult::TooComplex {
                reason, node_type, ..
            } => (reason, node_type),
            other => panic!("{command:?}: expected too-complex, got {other:?}"),
        }
    }

    /// CC 2.1.88 `parseForSecurity` and `checkSemantics` under Node 24.12
    /// with `TREE_SITTER_BASH`, Bun 1.4.2 cross-checked
    /// (`tests/fixtures/oracles/bash-ast-2.1.88/parse-for-security.jsonl`,
    /// 2,590 rows: the 491 hand-written commands, the 3 shortest inputs for
    /// each of 270 (walker, node type) and outcome pairs CC hits in the
    /// corpora, 297 commands for `checkSemantics` and the rarer walker
    /// branches, and samples; see `docs/BASH_PARSER_DIVERGENCE.md` §10). A
    /// row with `d` is one of this port's deviations, and `r` is CC with them
    /// applied, `cc` CC's own where it differs: `D1` (heredoc delimiters above
    /// U+FFFF, `bash_parser.rs#peek_code_point`) and `depth` (Rust stopped at
    /// `MAX_PARSE_DEPTH` or [`MAX_WALK_DEPTH`] and sets `depth_exceeded`; CC
    /// may stop too, on its node budget or the JS stack). CC's
    /// `slice(1, -1)` can leave half of a surrogate pair, which the rows
    /// hold as U+FFFD ([`strip_raw_string`]). The walk runs on a large stack
    /// so that a broken bound reads as a mismatch, not as a crash.
    #[test]
    fn parse_for_security_matches_cc_2_1_88_oracle_corpus() {
        let corpus = include_str!(
            "../../../tests/fixtures/oracles/bash-ast-2.1.88/parse-for-security.jsonl"
        );
        let (rows, mismatches) = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let mut rows = 0;
                let mismatches = corpus
                    .lines()
                    .filter_map(|line| {
                        rows += 1;
                        let row: Value = serde_json::from_str(line).unwrap();
                        let s = row["s"].as_str().unwrap();
                        let result = parse_for_security(s);
                        let depth_exceeded = matches!(
                            result,
                            ParseForSecurityResult::TooComplex {
                                depth_exceeded: true,
                                ..
                            }
                        );
                        let ok = oracle_shape(&result) == row["r"]
                            && depth_exceeded == (row["d"] == "depth");
                        (!ok).then(|| (s.chars().take(200).collect::<String>(), result))
                    })
                    .collect::<Vec<_>>();
                (rows, mismatches)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows, 2590);
    }

    /// CC has no `has_error` gate (§4.2 L1): the walk takes the tree as the
    /// parser builds it, which accepts unclosed quotes and parentheses and
    /// drops a stray `;;`, and an `ERROR` node is too complex only where the
    /// walk meets it. Expected values: CC 2.1.88 `parseForSecurity`, Node
    /// 24.12 and Bun 1.4.2, `TREE_SITTER_BASH`.
    #[test]
    fn walk_takes_the_tree_without_an_error_gate_as_official() {
        assert_eq!(argvs("git push -i \""), [["git", "push", "-i", ""]]);
        assert_eq!(argvs("(echo a"), [["echo", "a"]]);
        assert_eq!(argvs("echo \"abc"), [["echo", "abc"]]);
        assert_eq!(argvs("echo 'abc"), [["echo", "ab"]]);
        assert_eq!(argvs("cat;;rm"), [vec!["cat"], vec!["rm"]]);
        assert_eq!(argvs("'rm"), [["r"]]);
        assert_eq!(argvs("[a]"), [["[[", "a]"]]);
        for command in ["}", "test x = y", "do rm"] {
            assert_eq!(
                too_complex_shape(command),
                ("Parse error".to_string(), Some("ERROR".to_string())),
                "{command:?}"
            );
        }
        assert_eq!(
            too_complex_shape("ls 2>"),
            (
                "Unrecognized redirect shape".to_string(),
                Some("file_redirect".to_string())
            )
        );
    }

    /// CC walks every child, the anonymous `$` included (§4.2 L2), which is
    /// no type the walkers allow outside a string. Expected values as above.
    #[test]
    fn anonymous_dollar_is_too_complex_as_official() {
        for command in [
            "rm $",
            "echo $\"x\"",
            "echo || echo $",
            "cat \\) $ \"a b\"",
            "echo a$",
        ] {
            assert_eq!(
                too_complex_shape(command),
                ("Unhandled node type: $".to_string(), Some("$".to_string())),
                "{command:?}"
            );
        }
        assert_eq!(argvs("echo \"a$\""), [["echo", "a$"]]);
    }

    /// CC `ast.ts:1648`: a double-quoted string with no content child that is
    /// longer than `""` holds only whitespace, which bash keeps and the walk
    /// would drop (§4.2 L4). Expected values as above.
    #[test]
    fn whitespace_only_string_is_too_complex_as_official() {
        for command in ["ls \"\t\"", "ls \" \"", "echo \" \"x"] {
            assert_eq!(
                too_complex_shape(command),
                (
                    "Unhandled node type: string".to_string(),
                    Some("string".to_string())
                ),
                "{command:?}"
            );
        }
        assert_eq!(argvs("echo \"\""), [["echo", ""]]);
    }

    /// CC fills each byte of a gap between string children with `\n` and
    /// counts it as literal content (§4.2 L5), and strips a raw string with
    /// `slice(1, -1)` whether or not it is closed (L6); half of a surrogate
    /// pair left by the slice is U+FFFD here. Expected values as above.
    #[test]
    fn string_gaps_and_raw_string_slices_as_official() {
        let ParseForSecurityResult::Simple { commands } = parse_for_security("echo \"a\nb\"")
        else {
            panic!("simple");
        };
        assert_eq!(commands[0].argv, ["echo", "a\nb"]);
        assert_eq!(commands[0].text, "echo 'a\nb'");
        assert_eq!(argvs("echo 'a"), [["echo", ""]]);
        assert_eq!(argvs("echo '\u{1f600}"), [["echo", "\u{fffd}"]]);
    }

    /// CC `ast.ts:764-880` walks every child of `while_statement` (the parser
    /// also gives `until` that type), so each statement of the condition list
    /// is a command; `if`/`elif` conditions and `for` lists go the same way.
    /// Expected values: CC 2.1.88 `parseForSecurity`, Node 24.12 and Bun
    /// 1.4.2, `TREE_SITTER_BASH`.
    #[test]
    fn condition_lists_yield_every_statement_as_official() {
        let cases: [(&str, Vec<Vec<&str>>); 7] = [
            (
                "while true; rm -rf ~; do break; done",
                vec![vec!["true"], vec!["rm", "-rf", "~"], vec!["break"]],
            ),
            (
                "until true; rm -rf /tmp/x; do :; done",
                vec![vec!["true"], vec!["rm", "-rf", "/tmp/x"], vec![":"]],
            ),
            (
                "while git status; rm -rf x; do break; done",
                vec![vec!["git", "status"], vec!["rm", "-rf", "x"], vec!["break"]],
            ),
            (
                "while true\nrm -rf x\ndo break\ndone",
                vec![vec!["true"], vec!["rm", "-rf", "x"], vec!["break"]],
            ),
            (
                "if true; rm -rf x; then :; fi",
                vec![vec!["true"], vec!["rm", "-rf", "x"], vec![":"]],
            ),
            (
                "if true; then :; elif true; rm -rf x; then :; fi",
                vec![
                    vec!["true"],
                    vec![":"],
                    vec!["true"],
                    vec!["rm", "-rf", "x"],
                    vec![":"],
                ],
            ),
            (
                "for f in a b; do rm -rf x; done",
                vec![vec!["rm", "-rf", "x"]],
            ),
        ];
        for (command, expected) in cases {
            assert_eq!(argvs(command), expected, "{command:?}");
        }
        assert_eq!(
            too_complex_shape("while true & rm -rf x; do :; done"),
            ("Unhandled node type: &".to_string(), Some("&".to_string()))
        );
        // A then-body statement gets its own scope copy.
        assert_eq!(
            too_complex_shape("if true; then A=1; echo $A; fi"),
            (
                "Contains simple_expansion".to_string(),
                Some("simple_expansion".to_string())
            )
        );
    }

    /// CC's `SHELL_KEYWORDS` (`bashParser.ts:87-103`) has 15 words: `time` is
    /// a wrapper `checkSemantics` strips and `coproc` an eval-like builtin.
    /// Expected values as above.
    #[test]
    fn shell_keywords_are_cc_s_and_time_and_coproc_are_no_keywords() {
        assert_eq!(
            SHELL_KEYWORDS,
            [
                "if", "then", "elif", "else", "fi", "while", "until", "for", "in", "do", "done",
                "case", "esac", "function", "select",
            ]
        );
        let semantics = |command: &str| {
            let ParseForSecurityResult::Simple { commands } = parse_for_security(command) else {
                panic!("{command:?} parses");
            };
            check_semantics(&commands)
        };
        assert_eq!(semantics("time rm -rf x"), SemanticCheckResult::Ok);
        assert_eq!(
            semantics("coproc rm -rf x"),
            SemanticCheckResult::Unsafe {
                reason: "'coproc' evaluates arguments as shell code".to_string()
            }
        );
        assert_eq!(
            semantics("in x"),
            SemanticCheckResult::Unsafe {
                reason: "Shell keyword 'in' as command name — tree-sitter mis-parse".to_string()
            }
        );
    }

    /// CC `ast.ts:408-457`: the pre-checks and the trim check come before the
    /// abort, and every abort is CC's `PARSE_ABORTED` result. A depth abort
    /// is marked (`depth_exceeded`); the node budget and the deadline are
    /// CC's.
    #[test]
    fn parse_aborts_follow_the_pre_checks_and_only_depth_is_marked() {
        for abort in [ParseAbort::Budget, ParseAbort::Timeout, ParseAbort::Depth] {
            assert_eq!(
                parse_for_security_from_ast("echo x", Err(abort)),
                parse_aborted(abort == ParseAbort::Depth)
            );
            assert_eq!(
                parse_for_security_from_ast("echo\u{a0}x", Err(abort)),
                ParseForSecurityResult::TooComplex {
                    reason: "Contains Unicode whitespace".to_string(),
                    node_type: None,
                    depth_exceeded: false,
                }
            );
            assert_eq!(
                parse_for_security_from_ast(" \t", Err(abort)),
                ParseForSecurityResult::Simple {
                    commands: Vec::new()
                }
            );
        }
        // 14 nested subshells parse; 15 pass `MAX_PARSE_DEPTH`, where CC
        // still walks them (Node: `x`).
        let subshells = |levels: usize| format!("{}x{}", "( ".repeat(levels), " )".repeat(levels));
        assert_eq!(argvs(&subshells(14)), [["x"]]);
        assert_eq!(parse_for_security(&subshells(15)), parse_aborted(true));
        // A JS-only trim set: NEL is no JS whitespace.
        assert!(matches!(
            parse_for_security("\u{85}"),
            ParseForSecurityResult::Simple { commands } if commands.len() == 1
        ));
        assert_eq!(
            parse_for_security(""),
            ParseForSecurityResult::Simple {
                commands: Vec::new()
            }
        );
        assert_eq!(
            parse_for_security(&format!("echo {}", "x".repeat(10_001))),
            ParseForSecurityResult::ParseUnavailable
        );
    }

    #[test]
    fn semantic_checks_see_wrapped_eval_and_argv_hazards() {
        for command in [
            "eval 'echo bad'",
            "timeout -k 1 5 eval 'echo bad'",
            "env FOO=bar jq 'system(\"id\")'",
            "cat /proc/self/environ",
            "printf -v 'a[$(id)]' x",
        ] {
            let ParseForSecurityResult::Simple { commands } = parse_for_security(command) else {
                panic!("{command:?} should have a static argv parse");
            };
            assert!(
                matches!(
                    check_semantics(&commands),
                    SemanticCheckResult::Unsafe { .. }
                ),
                "{command:?} must fail semantic checks"
            );
        }
        let ParseForSecurityResult::Simple { commands } =
            parse_for_security("command -v git && fc -l && compgen -c")
        else {
            panic!("safe semantic fixture parses");
        };
        assert_eq!(check_semantics(&commands), SemanticCheckResult::Ok);
    }

    /// Expected reasons: CC 2.1.88 `checkSemantics`, Node 24.12 and Bun 1.4.2.
    #[test]
    fn semantic_subscript_and_wrapper_attack_matrix_matches_cc_2_1_88() {
        let subscript = "contains array subscript — bash evaluates $(cmd) in subscripts";
        for (command, reason) in [
            (
                "printf -v 'a[$(id)]' x",
                Some(format!("'printf -v' operand {subscript}")),
            ),
            (
                "printf -rv 'a[$(id)]' x",
                Some(format!("'printf -v' (combined in '-rv') operand {subscript}")),
            ),
            (
                "printf '-va[$(id)]' x",
                Some(format!("'printf -v' (fused) operand {subscript}")),
            ),
            (
                "read 'a[$(id)]' <<< data",
                Some(format!("'read' positional NAME 'a[$(id)]' {subscript}")),
            ),
            ("read -p '[safe] ' variable", None),
            (
                "[[ 'a[$(id)]' -eq 0 ]]",
                Some(
                    "'[[ ... -eq ... ]]' operand contains array subscript — bash arithmetically evaluates $(cmd) in subscripts"
                        .to_string(),
                ),
            ),
            (
                "jq -f=script.jq input.json",
                Some(
                    "jq command contains dangerous flags that could execute code or read arbitrary files"
                        .to_string(),
                ),
            ),
            (
                "nice $((0-5)) jq 'system(\"id\")'",
                Some(
                    "nice argument '$((0-5))' contains expansion — cannot statically determine wrapped command"
                        .to_string(),
                ),
            ),
        ] {
            let ParseForSecurityResult::Simple { commands } = parse_for_security(command) else {
                panic!("semantic fixture should tokenize: {command:?}");
            };
            let expected = match reason {
                Some(reason) => SemanticCheckResult::Unsafe { reason },
                None => SemanticCheckResult::Ok,
            };
            assert_eq!(check_semantics(&commands), expected, "{command:?}");
        }
    }

    /// CC's `checkSemantics` throws a TypeError for these (`ast.ts:2428`
    /// reads `SUBSCRIPT_EVAL_FLAGS[name]` off `Object.prototype`, Node 24.12
    /// and Bun 1.4.2), which hasPermissionsToUseTool turns into an ask; Rust
    /// asks through `Unsafe`. Without an argument CC's loop never runs.
    #[test]
    fn object_prototype_command_names_ask_as_officials_thrown_check_does() {
        for name in [
            "toString",
            "toLocaleString",
            "valueOf",
            "hasOwnProperty",
            "propertyIsEnumerable",
            "isPrototypeOf",
            "__defineGetter__",
            "__defineSetter__",
            "__lookupGetter__",
            "__lookupSetter__",
            "constructor",
            "__proto__",
        ] {
            let command = format!("{name} a");
            let ParseForSecurityResult::Simple { commands } = parse_for_security(&command) else {
                panic!("should tokenize: {command:?}");
            };
            assert_eq!(
                check_semantics(&commands),
                SemanticCheckResult::Unsafe {
                    reason: format!("'{name}' cannot be checked for array-subscript flags"),
                },
                "{command:?}"
            );
            let ParseForSecurityResult::Simple { commands } = parse_for_security(name) else {
                panic!("should tokenize: {name:?}");
            };
            assert_eq!(
                check_semantics(&commands),
                SemanticCheckResult::Ok,
                "{name:?}"
            );
        }
        let ParseForSecurityResult::Simple { commands } = parse_for_security("toStrings a") else {
            panic!("should tokenize");
        };
        assert_eq!(check_semantics(&commands), SemanticCheckResult::Ok);
    }

    /// Expected values: CC 2.1.88 `parseForSecurity`, Node 24.12 and Bun
    /// 1.4.2, `TREE_SITTER_BASH`.
    #[test]
    fn tracked_scope_control_flow_and_literal_expansions_match_cc_2_1_88() {
        let cases: [(&str, Vec<Vec<&str>>); 12] = [
            ("FOO=bar && echo \"$FOO\"", vec![vec!["echo", "bar"]]),
            (
                "if true; then echo hi; fi",
                vec![vec!["true"], vec!["echo", "hi"]],
            ),
            (
                "while false; do echo x; done",
                vec![vec!["false"], vec!["echo", "x"]],
            ),
            (
                "[[ -f foo ]] && cat foo",
                vec![vec!["[[", "-f", "foo"], vec!["cat", "foo"]],
            ),
            (
                "echo \"prefix$HOME\"",
                vec![vec!["echo", "prefix__TRACKED_VAR__"]],
            ),
            (
                "X=\"a b\"; printf \"%s\" \"$X\"",
                vec![vec!["printf", "%s", "a b"]],
            ),
            ("cat <<< hello", vec![vec!["cat"]]),
            ("echo $((1+2))", vec![vec!["echo", "$((1+2))"]]),
            ("declare X=foo", vec![vec!["declare", "X=foo"]]),
            ("cat <<'EOF'\nhello\nEOF", vec![vec!["cat"]]),
            (
                "gh pr create --body \"$(cat <<'EOF'\n## Summary\ntext\nEOF\n)\"",
                vec![vec!["gh", "pr", "create", "--body", ""]],
            ),
            (
                "rm \"$(cat <<'EOF'\n/etc/passwd\nEOF\n)\"",
                vec![vec!["rm", "/etc/passwd"]],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(argvs(source), expected, "source={source:?}");
        }
        let ParseForSecurityResult::Simple { commands } = parse_for_security("echo hi 2>&1 > out")
        else {
            panic!("redirect fixture parses");
        };
        assert_eq!(commands[0].text, "echo hi");
        assert_eq!(
            commands[0].redirects,
            vec![
                Redirect {
                    op: ">&".to_string(),
                    target: "1".to_string(),
                    fd: Some(2),
                },
                Redirect {
                    op: ">".to_string(),
                    target: "out".to_string(),
                    fd: None,
                },
            ]
        );
        assert_eq!(
            argvs("echo \"status: $(git status)\""),
            vec![
                vec!["git", "status"],
                vec!["echo", "status: __CMDSUB_OUTPUT__"],
            ]
        );
    }

    /// Expected values as above: each is too complex.
    #[test]
    fn scope_boundaries_and_dynamic_values_remain_fail_closed() {
        for command in [
            "FOO=bar echo \"$FOO\"",
            "true || FLAG=--safe && cmd $FLAG",
            "echo $HOME",
            "echo \"$HOME\"",
            "X=\"a b\"; printf '%s' $X",
            "cat <<EOF\nhello\nEOF",
            "x=1; echo $((x+2))",
            "X=(a b)",
            "f(){ echo hi; }; f",
            "echo {a'}',b}",
            "cat \"$(cat <<'EOF'\n/proc/self/environ\nEOF\n)\"",
            "cat \"$(printf /etc/passwd)\"",
            "cat $UNTRUSTED",
            "echo\u{00a0}git status",
        ] {
            assert!(
                matches!(
                    parse_for_security(command),
                    ParseForSecurityResult::TooComplex { .. }
                ),
                "expected fail-closed parse for {command:?}"
            );
        }
    }

    /// CC `ast.ts:314` `/\{[^}]*['"]/` needs no closing brace: `echo {a'` is
    /// too complex before the parse. Expected values: CC 2.1.88
    /// `parseForSecurity`, Node 24.12 and Bun 1.4.2.
    #[test]
    fn brace_with_quote_pre_check_needs_no_closing_brace_as_official() {
        for command in ["echo {a'", "echo {a'}',b}"] {
            assert_eq!(
                parse_for_security(command),
                ParseForSecurityResult::TooComplex {
                    reason: "Contains brace with quote character (expansion obfuscation)"
                        .to_string(),
                    node_type: None,
                    depth_exceeded: false,
                },
                "{command:?}"
            );
        }
    }

    /// CC `ast.ts:1773` tests a quoted cat heredoc body with
    /// `/\bsystem\s*\(/`; JS `\b` is ASCII, so `é` before `system(` is a word
    /// boundary (Node: too complex) and `x` is not (simple).
    #[test]
    fn heredoc_jq_system_boundary_is_ascii_as_official() {
        let body = |text: &str| format!("cat \"$(cat <<'EOF'\n{text}\nEOF\n)\"");
        assert_eq!(
            ["\u{e9}system(1)", "xsystem(1)"].map(|text| matches!(
                parse_for_security(&body(text)),
                ParseForSecurityResult::TooComplex { .. }
            )),
            [true, false]
        );
    }

    /// The smallest stack `parse_for_security` runs on in production; see
    /// [`MAX_WALK_DEPTH`].
    const SMALLEST_PRODUCTION_STACK: usize = 2 * 1024 * 1024;

    /// Nestings `head + prefix * n + middle + suffix * n + tail`: the
    /// recursive ones, which the parser's bound stops, from the costliest per
    /// level, then the chains the parser builds in a loop, whose walk the
    /// walk's bound stops.
    const DEEP_NESTINGS: [(&str, &str, &str, &str, &str); 36] = [
        ("", "a=\"$(", "b", ")\" b", ""),
        ("", "export a=\"$(", "b", ")\"", ""),
        ("", "local a=\"$(", "b", ")\"", ""),
        ("", "echo x\"$(", "b", ")\"", ""),
        ("", "echo \"$(a&&", "a", ")\"", ""),
        ("", "a <<< \"$(", "b", ")\"", ""),
        ("", "a > \"$(", "b", ")\"", ""),
        ("", "b x > \"$(", "b", ")\"", ""),
        ("", "echo \"$(", "echo x", ")\"", ""),
        ("", "\"$(", "x", ")\"", ""),
        ("", "[[ x == \"$(", "a", ")\" ]]", ""),
        ("", "a=\"$(", "x", ")\"", ""),
        ("", "[[ \"$(", "a", ")\" ]]", ""),
        ("", "for a in \"$(", "b", ")\"; do c; done", ""),
        ("", "a=$(", "x", ")", ""),
        ("", "while a; do ", "b", "; done", ""),
        ("", "until a; do ", "b", "; done", ""),
        ("", "for a in b; do ", "c", "; done", ""),
        ("", "while ", "a", "; do b; done", ""),
        ("", "if a; then ", "b", "; fi", ""),
        ("", "(a&&", "a", ")", ""),
        ("", "! (", "x", ")", ""),
        ("", "( ", "x", " )", ""),
        ("[[ ", "( ", "x", " )", " ]]"),
        ("[[ ", "! ", "x", "", " ]]"),
        ("echo $((", "(", "1", ")", "))"),
        ("echo \"$((", "(", "1", ")", "))\""),
        ("", "echo \"`", "a", "`\"", ""),
        ("", "a&&", "a", "", ""),
        ("", "a||", "a", "", ""),
        ("", "a>b&&", "a", "", ""),
        ("", "a 2>b && ", "a", "", ""),
        ("[[ ", "a && ", "a", "", " ]]"),
        ("echo $((", "1+", "1", "", "))"),
        ("echo \"$((", "1+", "1", "", "))\""),
        ("", "true && ", "rm -rf x", "", ""),
    ];

    fn nested(shape: (&str, &str, &str, &str, &str), levels: usize) -> String {
        let (head, prefix, middle, suffix, tail) = shape;
        format!(
            "{head}{}{middle}{}{tail}",
            prefix.repeat(levels),
            suffix.repeat(levels)
        )
    }

    /// The deepest nesting of `shape` within CC's 10,000-unit command length
    /// (the shapes are ASCII, one unit per byte).
    fn deepest_nesting(shape: (&str, &str, &str, &str, &str)) -> String {
        let (head, prefix, middle, suffix, tail) = shape;
        let levels =
            (10_000 - head.len() - middle.len() - tail.len()) / (prefix.len() + suffix.len());
        let command = nested(shape, levels);
        assert!(
            command.is_ascii()
                && command.len() <= 10_000
                && command.len() + prefix.len() + suffix.len() > 10_000
        );
        command
    }

    /// Each shape at its deepest within the length limit ends with CC's
    /// `PARSE_ABORTED` result, marked as a depth abort, on the smallest
    /// production stack: the recursive ones at the parser's bound, the
    /// loop-built chains at the walk's. Without the bounds these overflow
    /// 2 MiB, which aborts the process, so the test runs in a child process.
    #[test]
    fn deep_nesting_aborts_the_walk_on_the_smallest_production_stack() {
        if !crate::utils::test_env::in_child_process(
            module_path!(),
            "deep_nesting_aborts_the_walk_on_the_smallest_production_stack",
            &[],
        ) {
            return;
        }
        let results = std::thread::Builder::new()
            .stack_size(SMALLEST_PRODUCTION_STACK)
            .spawn(|| {
                DEEP_NESTINGS
                    .iter()
                    .map(|&shape| {
                        let command = deepest_nesting(shape);
                        let result = parse_for_security(&command);
                        (command, result)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap()
            .join()
            .unwrap();
        for (command, result) in results {
            assert_eq!(
                result,
                parse_aborted(true),
                "{}",
                command.chars().take(40).collect::<String>()
            );
        }
    }

    /// The bound counts live dispatcher calls: `n` `&&` give the program, `n`
    /// nested lists and the last command in `collect_commands`, then
    /// `walk_argument` for its name, `n + 3` in all. CC walks both (Node:
    /// `n + 1` commands).
    #[test]
    fn walk_depth_bound_admits_its_own_depth() {
        let and_list = |levels: usize| format!("{}a", "a && ".repeat(levels));
        assert_eq!(
            argvs(&and_list(MAX_WALK_DEPTH - 3)).len(),
            MAX_WALK_DEPTH - 2
        );
        assert_eq!(
            parse_for_security(&and_list(MAX_WALK_DEPTH - 2)),
            parse_aborted(true)
        );
        // Every level is released as the walk returns, aborted or not.
        assert_eq!(WALK_DEPTH.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn node_type_ids_follow_dangerous_types() {
        assert_eq!(node_type_id(None), -2);
        assert_eq!(node_type_id(Some("")), -2);
        assert_eq!(node_type_id(Some("ERROR")), -1);
        assert_eq!(node_type_id(Some("command_substitution")), 1);
        assert_eq!(node_type_id(Some("heredoc_redirect")), 18);
        assert_eq!(node_type_id(Some("word")), 0);
    }
}
