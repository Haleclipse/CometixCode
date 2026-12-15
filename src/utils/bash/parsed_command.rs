//! Parsed Bash command abstraction.
//!
//! Maps to: CC `utils/bash/ParsedCommand.ts:1-318`. The tree implementation
//! reads the trees of CC's own parser (`bashParser.ts`, ported as
//! `bash_parser.rs`), whose offsets are UTF-8 bytes; the regex fallback
//! delegates to the shell-quote helpers in `commands.rs`.

use super::parser::{Node, parse_command};
use super::tree_sitter_analysis::{TreeSitterAnalysis, analyze_command};
use crate::utils::string_utils::{JsTrim, is_js_whitespace};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRedirection {
    pub target: String,
    pub operator: String,
}

pub trait IParsedCommand {
    fn original_command(&self) -> &str;
    fn get_pipe_segments(&self) -> Vec<String>;
    fn without_output_redirections(&self) -> String;
    fn get_output_redirections(&self) -> Vec<OutputRedirection>;
    fn get_tree_sitter_analysis(&self) -> Option<&TreeSitterAnalysis>;
}

/// Maps to CC `RegexParsedCommand_DEPRECATED`.
#[derive(Clone, Debug)]
pub struct RegexParsedCommandDeprecated {
    original_command: String,
}

impl RegexParsedCommandDeprecated {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            original_command: command.into(),
        }
    }
}

impl IParsedCommand for RegexParsedCommandDeprecated {
    fn original_command(&self) -> &str {
        &self.original_command
    }

    fn get_pipe_segments(&self) -> Vec<String> {
        let parts = super::commands::split_command_with_operators(&self.original_command);
        let mut segments = Vec::new();
        let mut current = Vec::new();
        for part in parts {
            if part == "|" {
                if !current.is_empty() {
                    segments.push(std::mem::take(&mut current).join(" "));
                }
            } else {
                current.push(part);
            }
        }
        if !current.is_empty() {
            segments.push(current.join(" "));
        }
        if segments.is_empty() {
            vec![self.original_command.clone()]
        } else {
            segments
        }
    }

    fn without_output_redirections(&self) -> String {
        if !self.original_command.contains('>') {
            return self.original_command.clone();
        }
        let extracted = super::commands::extract_output_redirections(&self.original_command);
        if extracted.redirections.is_empty() {
            self.original_command.clone()
        } else {
            extracted.command_without_redirections
        }
    }

    fn get_output_redirections(&self) -> Vec<OutputRedirection> {
        super::commands::extract_output_redirections(&self.original_command).redirections
    }

    fn get_tree_sitter_analysis(&self) -> Option<&TreeSitterAnalysis> {
        None
    }
}

/// Maps to: CC `ParsedCommand.ts:101-104` `RedirectionNode`.
#[derive(Clone, Debug)]
struct RedirectionNode {
    output: OutputRedirection,
    start_index: usize,
    end_index: usize,
}

/// Maps to: CC `ParsedCommand.ts:106-111` `visitNodes`.
fn visit_nodes<'n, 'a>(node: &'n Node<'a>, visitor: &mut impl FnMut(&'n Node<'a>)) {
    visitor(node);
    for child in &node.children {
        visit_nodes(child, visitor);
    }
}

/// Maps to: CC `ParsedCommand.ts:113-129` `extractPipePositions`.
fn extract_pipe_positions(root_node: &Node<'_>) -> Vec<usize> {
    let mut pipe_positions = Vec::new();
    visit_nodes(root_node, &mut |node| {
        if node.r#type == "pipeline" {
            for child in &node.children {
                if child.r#type == "|" {
                    pipe_positions.push(child.start_index);
                }
            }
        }
    });
    // visitNodes is depth-first. For `a | b && c | d`, the outer `list` nests
    // the second pipeline as a sibling of the first, so the outer `|` is
    // visited before the inner one — positions arrive out of order.
    // getPipeSegments iterates them to slice left-to-right, so sort here.
    pipe_positions.sort_unstable();
    pipe_positions
}

/// Maps to: CC `ParsedCommand.ts:131-149` `extractRedirectionNodes`.
fn extract_redirection_nodes(root_node: &Node<'_>) -> Vec<RedirectionNode> {
    let mut redirections = Vec::new();
    visit_nodes(root_node, &mut |node| {
        if node.r#type == "file_redirect" {
            let children = &node.children;
            let op = children
                .iter()
                .find(|child| child.r#type == ">" || child.r#type == ">>");
            let target = children.iter().find(|child| child.r#type == "word");
            if let (Some(op), Some(target)) = (op, target) {
                redirections.push(RedirectionNode {
                    start_index: node.start_index,
                    end_index: node.end_index,
                    output: OutputRedirection {
                        target: target.text.to_string(),
                        operator: op.r#type.to_string(),
                    },
                });
            }
        }
    });
    redirections
}

/// Node `Buffer#subarray(start, end)`: indices clamped to the buffer, empty
/// when the end is at or before the start.
fn subarray(bytes: &[u8], start: usize, end: usize) -> &[u8] {
    let (start, end) = (start.min(bytes.len()), end.min(bytes.len()));
    if end <= start {
        &[]
    } else {
        &bytes[start..end]
    }
}

/// JS `.replace(/\s+/g, ' ')`: each run of JS whitespace becomes one space.
fn collapse_js_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            if !in_run {
                result.push(' ');
            }
            in_run = true;
        } else {
            result.push(ch);
            in_run = false;
        }
    }
    result
}

/// Maps to: CC `ParsedCommand.ts:151-238` `TreeSitterParsedCommand`.
/// `commandBytes` is the command's UTF-8 bytes, which the parser's offsets
/// index; Node's `Buffer#toString('utf8')` is `String::from_utf8_lossy`
/// (both put U+FFFD for each maximal invalid subsequence).
#[derive(Clone, Debug)]
struct TreeSitterParsedCommand {
    original_command: String,
    pipe_positions: Vec<usize>,
    redirection_nodes: Vec<RedirectionNode>,
    tree_sitter_analysis: TreeSitterAnalysis,
}

impl TreeSitterParsedCommand {
    fn command_bytes(&self) -> &[u8] {
        self.original_command.as_bytes()
    }
}

impl IParsedCommand for TreeSitterParsedCommand {
    fn original_command(&self) -> &str {
        &self.original_command
    }

    fn get_pipe_segments(&self) -> Vec<String> {
        if self.pipe_positions.is_empty() {
            return vec![self.original_command.clone()];
        }

        let mut segments = Vec::new();
        let mut current_start = 0usize;

        for &pipe_pos in &self.pipe_positions {
            let segment =
                String::from_utf8_lossy(subarray(self.command_bytes(), current_start, pipe_pos));
            let segment = segment.js_trim();
            if !segment.is_empty() {
                segments.push(segment.to_string());
            }
            current_start = pipe_pos + 1;
        }

        let last_segment =
            String::from_utf8_lossy(subarray(self.command_bytes(), current_start, usize::MAX));
        let last_segment = last_segment.js_trim();
        if !last_segment.is_empty() {
            segments.push(last_segment.to_string());
        }

        segments
    }

    fn without_output_redirections(&self) -> String {
        if self.redirection_nodes.is_empty() {
            return self.original_command.clone();
        }

        // JS `Array#sort` is stable, as `sort_by` is.
        let mut sorted = self.redirection_nodes.clone();
        sorted.sort_by(|a, b| b.start_index.cmp(&a.start_index));

        let mut result = self.command_bytes().to_vec();
        for redir in sorted {
            let mut next = subarray(&result, 0, redir.start_index).to_vec();
            next.extend_from_slice(subarray(&result, redir.end_index, usize::MAX));
            result = next;
        }
        collapse_js_whitespace(String::from_utf8_lossy(&result).js_trim())
    }

    fn get_output_redirections(&self) -> Vec<OutputRedirection> {
        self.redirection_nodes
            .iter()
            .map(|redirection| redirection.output.clone())
            .collect()
    }

    fn get_tree_sitter_analysis(&self) -> Option<&TreeSitterAnalysis> {
        Some(&self.tree_sitter_analysis)
    }
}

/// Maps to: CC `ParsedCommand.ts:250-268` `buildParsedCommandFromRoot`.
///
/// A tree deeper than [`MAX_TREE_DEPTH`] gives the regex implementation
/// instead (DEVIATION): the walks recurse once per tree level, as CC's do,
/// and `doParse` takes a JS stack overflow in them to that fallback. CC's
/// other caller, `checkCommandOperatorPermissions`
/// (`bashCommandHelpers.ts:187-192`), passes the tree its walk took to a
/// simple result, which the walk's and the parser's bounds keep shallower
/// than this one (see [`MAX_TREE_DEPTH`]).
pub fn build_parsed_command_from_root(command: &str, root: &Node<'_>) -> Box<dyn IParsedCommand> {
    if exceeds_tree_depth(root) {
        return Box::new(RegexParsedCommandDeprecated::new(command));
    }
    let pipe_positions = extract_pipe_positions(root);
    let redirection_nodes = extract_redirection_nodes(root);
    let analysis = analyze_command(root, command);
    Box::new(TreeSitterParsedCommand {
        original_command: command.to_string(),
        pipe_positions,
        redirection_nodes,
        tree_sitter_analysis: analysis,
    })
}

/// DEVIATION: a bound on the depth of the trees that
/// [`build_parsed_command_from_root`] and `parser.rs#parse_command` walk.
/// Their walks (`visit_nodes` here, `find_command_node` in `parser.rs`, and
/// `collect_quote_spans`, `walk_top_level`, `has_actual_operator_nodes` and
/// `extract_dangerous_patterns` in `tree_sitter_analysis.rs`) recurse once
/// per tree level, as CC's do. CC runs them inside `parseCommand`'s and
/// `doParse`'s `try` (`parser.ts:71-81`, `ParsedCommand.ts:275-287`), so a
/// JS stack overflow there falls back to `RegexParsedCommand_DEPRECATED`. A
/// Rust stack overflow cannot be caught and aborts the process, so the depth
/// is measured first, without recursion, and a deeper tree takes the same
/// fallback. Depth counts nodes from the root (the root alone is 1).
///
/// Measured on the 2 MiB stack that is the smallest one the Bash permission
/// check runs on in production (see `ast.rs` `MAX_WALK_DEPTH`). The parser's
/// depth bound (`bash_parser.rs` `MAX_PARSE_DEPTH`) stops every recursive
/// nesting; the deep trees that reach here are the ones the parser builds in
/// a loop (`a && b && …`, `a>b&&…`, `a 2>b | …`, `$((1+1+…))`), up to about
/// 3,300 levels within the 10,000-character limit. A `TREE_SITTER_BASH`
/// build's permission check parses such a command here to match deny and ask rules on
/// its text without redirections (`bash_permissions.rs`). The walks take
/// about 0.6 KB per tree level in a debug build (240,352 bytes for a 404-deep
/// `&&` list); the permission check over 157 deep commands, each at its
/// deepest within the length limit and with a `> out` variant, takes at most
/// 1,206,648 bytes of 2 MiB in a debug build and 443,424 in release, both for
/// the parser's own tree of `echo $((1+1+…))`. Every tree `ast.rs` walks to a
/// simple result, which the pipe re-check gets, is at most 82 deep (the
/// walk's and the parser's bounds), so those keep the tree implementation.
const MAX_TREE_DEPTH: usize = 400;

/// Whether `root`'s tree is deeper than [`MAX_TREE_DEPTH`] nodes, walked
/// without recursion.
pub(crate) fn exceeds_tree_depth(root: &Node<'_>) -> bool {
    let mut stack = vec![(root, 1usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return true;
        }
        stack.extend(node.children.iter().map(|child| (child, depth + 1)));
    }
    false
}

/// Maps to: CC `ParsedCommand.ts:240-248` `getTreeSitterAvailable`, which
/// is `parseCommand('echo test') !== null`, memoized. CC's `parseCommand`
/// returns `null` without `TREE_SITTER_BASH` (`parser.ts:65`), off in the
/// official build for both audiences; the port's `parse_command` has no gate
/// of its own, so it is decided here.
fn get_tree_sitter_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::TreeSitterBash,
        ) && parse_command("echo test").is_some()
    })
}

/// Maps to: CC `ParsedCommand.ts:270-290` `doParse`. Its `catch` has a
/// counterpart only for a too-deep tree ([`MAX_TREE_DEPTH`]), as neither
/// `parse_command` nor [`build_parsed_command_from_root`] can throw.
fn do_parse(command: &str) -> Option<Box<dyn IParsedCommand>> {
    if command.is_empty() {
        return None;
    }

    if get_tree_sitter_available()
        && let Some(data) = parse_command(command)
    {
        return Some(build_parsed_command_from_root(command, &data.root_node));
    }

    // Fallback to regex implementation
    Some(Box::new(RegexParsedCommandDeprecated::new(command)))
}

/// Maps to: CC `ParsedCommand.ts:305-318` `ParsedCommand`. CC keeps the last
/// command and its result (`lastCmd`, `lastResult`, `:297-298`) to skip
/// parsing the same string twice in a row; the result depends on the string
/// alone, so the cache is not observable and is not ported.
pub struct ParsedCommand;

impl ParsedCommand {
    /// Maps to: CC `ParsedCommand.parse(command)` (`:310-317`).
    pub fn parse(command: &str) -> Option<Box<dyn IParsedCommand>> {
        do_parse(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};

    #[test]
    fn regex_fallback_segments_and_removes_output_redirection() {
        let parsed = RegexParsedCommandDeprecated::new("printf 'a|b' | grep a > out");
        assert_eq!(parsed.get_pipe_segments(), ["printf 'a|b'", "grep a > out"]);
        assert_eq!(
            parsed.without_output_redirections(),
            "printf \"a|b\" | grep a"
        );
        assert_eq!(
            parsed.get_output_redirections(),
            [OutputRedirection {
                target: "out".to_string(),
                operator: ">".to_string(),
            }]
        );
    }

    fn root(command: &str) -> Node<'_> {
        let module = crate::utils::bash::bash_parser::get_parser_module().expect("parser");
        (module.parse)(command, None).expect("tree")
    }

    #[test]
    fn tree_builder_uses_utf8_byte_offsets() {
        let command = "printf '—' | cat > out";
        let parsed = build_parsed_command_from_root(command, &root(command));
        assert_eq!(parsed.get_pipe_segments(), ["printf '—'", "cat > out"]);
        assert_eq!(parsed.without_output_redirections(), "printf '—' | cat");
    }

    /// CC's random placeholder salt (`__NEW_LINE_<16 hex>__`), written as
    /// `_<salt>__` in the fixture.
    fn without_salt(text: &str) -> String {
        static SALT: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new("_[0-9a-f]{16}__").unwrap());
        SALT.replace_all(text, "_<salt>__").into_owned()
    }

    /// A parsed command as the fixture writes it: `{"k": "tree" | "regex" |
    /// "null", "p", "w", "o", "a"}`, `"a"` being `getTreeSitterAnalysis`'s
    /// fields in CC's order.
    fn summary(parsed: Option<&dyn IParsedCommand>) -> serde_json::Value {
        let Some(parsed) = parsed else {
            return serde_json::json!({ "k": "null" });
        };
        let analysis = parsed.get_tree_sitter_analysis();
        let mut out = serde_json::json!({
            "k": if analysis.is_some() { "tree" } else { "regex" },
            "p": parsed.get_pipe_segments().iter().map(|s| without_salt(s)).collect::<Vec<_>>(),
            "w": without_salt(&parsed.without_output_redirections()),
            "o": parsed
                .get_output_redirections()
                .iter()
                .map(|r| serde_json::json!([without_salt(&r.target), r.operator]))
                .collect::<Vec<_>>(),
        });
        if let Some(a) = analysis {
            let (q, c, d) = (
                &a.quote_context,
                &a.compound_structure,
                &a.dangerous_patterns,
            );
            out["a"] = serde_json::json!([
                q.with_double_quotes,
                q.fully_unquoted,
                q.unquoted_keep_quote_chars,
                c.has_compound_operators,
                c.has_pipeline,
                c.has_subshell,
                c.has_command_group,
                c.operators,
                c.segments,
                a.has_actual_operator_nodes,
                d.has_command_substitution,
                d.has_process_substitution,
                d.has_parameter_expansion,
                d.has_heredoc,
                d.has_comment,
            ]);
        }
        out
    }

    /// `parseCommand` as the fixture writes it: `null`, or `[envVars,
    /// commandNode as [type, startIndex, endIndex, text] or null,
    /// extractCommandArguments(commandNode) or null]`.
    fn parse_command_summary(command: &str) -> serde_json::Value {
        match super::parse_command(command) {
            None => serde_json::Value::Null,
            Some(data) => serde_json::json!([
                data.env_vars,
                data.command_node.as_ref().map(|n| serde_json::json!([
                    n.r#type,
                    n.start_index,
                    n.end_index,
                    n.text
                ])),
                data.command_node
                    .as_ref()
                    .map(super::super::parser::extract_command_arguments),
            ]),
        }
    }

    audience_tests!(#[test] fn parsed_command_matches_cc_2_1_88_oracle_corpus);

    /// Expected values are CC 2.1.88's, run under Node 24.12 and cross-checked
    /// under Bun 1.4.2 with `TREE_SITTER_BASH`: `ParsedCommand.parse` (`"pc"`,
    /// every method, `getTreeSitterAnalysis` included), `parseCommand` with
    /// `extractCommandArguments` (`"c"`) and `RegexParsedCommand_DEPRECATED`
    /// (`"r"`). The deviations are applied to CC's source for the expected
    /// values: heredoc delimiters above U+FFFF and `MAX_PARSE_DEPTH`
    /// (`bash_parser.rs`), and [`MAX_TREE_DEPTH`]. A row's `"d"` names the
    /// deviations it shows, `"cc"` holds CC's own values where they differ,
    /// `"bun"` Bun's where it differs from Node (Node's stack runs out
    /// first). 13 rows are heredoc commands whose regex-fallback values
    /// differed from CC's until `heredoc.rs` followed `heredoc.ts` (T10b-1),
    /// such as `cat <<A <<B` (two bodies, not extracted) and `cat <<"EO"x`
    /// (a delimiter the word goes on past). The rows are the
    /// hand-written commands, the two shortest of a 1,000,000-input random
    /// run for each output feature, samples of that run and of the 40,000
    /// 844-class inputs, the shortest of each deviation, and commands written
    /// for the pipe segments, redirections, quote context, compound structure
    /// and `parseCommand`. `ParsedCommand.parse` takes the tree only with
    /// `TREE_SITTER_BASH`, off in the official build, so the external pass
    /// checks it against the regex values and checks the tree implementation
    /// through [`build_parsed_command_from_root`]; the internal pass sets the
    /// oracle's build ([`crate::utils::test_env::tree_sitter_build`]). They run on
    /// a large stack, so that a broken depth bound fails a row instead of
    /// overflowing.
    fn parsed_command_matches_cc_2_1_88_oracle_corpus(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _tree_sitter = crate::utils::test_env::tree_sitter_build(audience.is_internal());
        let corpus = include_str!(
            "../../../tests/fixtures/oracles/bash-parsed-command-2.1.88/parsed-command.jsonl"
        );
        let (rows, mismatches) = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let internal = crate::utils::build_profile::build_audience().is_internal();
                let mut rows = 0;
                let mut mismatches = Vec::new();
                for line in corpus.lines() {
                    rows += 1;
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    let s = row["s"].as_str().unwrap();
                    // A field the row leaves out is not checked.
                    let mut check =
                        |what: &str,
                         actual: serde_json::Value,
                         expected: Option<&serde_json::Value>| {
                            if expected.is_some_and(|expected| actual != *expected) {
                                mismatches.push((
                                    what.to_string(),
                                    s.chars().take(80).collect::<String>(),
                                ));
                            }
                        };
                    // `doParse` returns `null` for an empty command in both builds.
                    let parsed = ParsedCommand::parse(s);
                    check(
                        "parse",
                        summary(parsed.as_deref()),
                        row.get(if internal || s.is_empty() { "pc" } else { "r" }),
                    );
                    check("parseCommand", parse_command_summary(s), row.get("c"));
                    let regex = RegexParsedCommandDeprecated::new(s);
                    check("regex", summary(Some(&regex)), row.get("r"));
                    if row["pc"]["k"] == "tree"
                        && let super::super::parser::ParseCommandRawResult::Parsed(root) =
                            super::super::parser::parse_command_raw(s)
                    {
                        check(
                            "build",
                            summary(Some(build_parsed_command_from_root(s, &root).as_ref())),
                            row.get("pc"),
                        );
                    }
                }
                (rows, mismatches)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows, 1755);
    }

    /// CC trims the pipe segments with JS `trim()` (`ParsedCommand.ts:193`,
    /// `:203`), which strips U+FEFF and keeps U+0085; Rust's `str::trim` does
    /// the reverse. The first command is T10a-6b-1's last wider row: CC's
    /// second segment keeps the NEL, and its re-check finds `xargs rm`.
    #[test]
    fn pipe_segments_trim_js_whitespace_as_official() {
        let segments = |command: &str| {
            build_parsed_command_from_root(command, &root(command)).get_pipe_segments()
        };
        assert_eq!(
            segments("find|git status /tmp/x 'a b'||xargs rm >& \u{85}"),
            ["find", "git status /tmp/x 'a b'||xargs rm >& \u{85}"]
        );
        assert_eq!(
            segments("echo a |\u{85}rm -rf x"),
            ["echo a", "\u{85}rm -rf x"]
        );
        assert_eq!(
            segments("echo a\u{85}| rm -rf x"),
            ["echo a\u{85}", "rm -rf x"]
        );
        assert_eq!(segments("echo a |\u{feff}rm -rf x"), ["echo a", "rm -rf x"]);
        assert_eq!(
            segments("echo a\u{feff} | rm -rf x\u{feff}"),
            ["echo a", "rm -rf x"]
        );
        assert_eq!(segments("echo a |\u{a0}rm -rf x"), ["echo a", "rm -rf x"]);
        assert_eq!(segments("echo a | | rm x"), ["echo a", "| rm x"]);
        assert_eq!(segments("a | b && c | d"), ["a", "b && c", "d"]);
    }

    /// CC's `.trim().replace(/\s+/g, ' ')` (`ParsedCommand.ts:225`) on the
    /// text with the `>`/`>>` redirections cut out: JS whitespace, so NEL
    /// stays, and only redirections whose target is a `word`.
    #[test]
    fn without_output_redirections_collapses_js_whitespace_as_official() {
        let without = |command: &str| {
            build_parsed_command_from_root(command, &root(command)).without_output_redirections()
        };
        assert_eq!(without("cmd 2> err > out"), "cmd");
        assert_eq!(without("cmd > out\u{85}more"), "cmd");
        assert_eq!(without("cmd\u{feff}> out"), "cmd");
        assert_eq!(without("a > x && b > y"), "a && b");
        assert_eq!(
            without("cd ~/src && find path 2>/dev/null"),
            "cd ~/src && find path"
        );
        assert_eq!(
            without("\u{85} nohup rm 2> &1 /tmp/x"),
            "\u{85} nohup rm 2> &1 /tmp/x"
        );
        // The redirect takes the words after its target with it.
        assert_eq!(without("cat\t>\u{85}x  y\u{85}"), "cat");
        assert_eq!(without("a  b\u{85} >out\tc"), "a b\u{85}");
        assert_eq!(without("x\u{3000}>\u{3000}y  z"), "x");
    }

    /// `"a&&"` repeated `n` times before an `a` is a list nested `n` deep, a
    /// tree `n + 4` deep. At [`MAX_TREE_DEPTH`] the tree implementation
    /// runs; one deeper takes the regex fallback, in both
    /// [`build_parsed_command_from_root`] and `parse_command` (DEVIATION: CC
    /// walks such trees until its stack runs out).
    fn depth(command: &str) -> usize {
        let mut max = 0;
        let tree = root(command);
        let mut stack = vec![(&tree, 1)];
        while let Some((node, d)) = stack.pop() {
            max = max.max(d);
            stack.extend(node.children.iter().map(|child| (child, d + 1)));
        }
        max
    }

    #[test]
    fn trees_past_the_depth_bound_take_the_regex_fallback() {
        // `ParsedCommand` reads the tree only with `TREE_SITTER_BASH`.
        let _tree_sitter = crate::utils::test_env::tree_sitter_build(true);
        let chain = |n: usize| format!("{}a", "a&&".repeat(n));
        let within = chain(MAX_TREE_DEPTH - 4);
        let past = chain(MAX_TREE_DEPTH - 3);
        assert_eq!(
            (depth(&within), depth(&past)),
            (MAX_TREE_DEPTH, MAX_TREE_DEPTH + 1)
        );
        let tree = |command: &str| {
            build_parsed_command_from_root(command, &root(command))
                .get_tree_sitter_analysis()
                .is_some()
        };
        assert!(tree(&within));
        assert!(!tree(&past));
        assert!(super::super::parser::parse_command(&within).is_some());
        assert!(super::super::parser::parse_command(&past).is_none());
        assert!(
            ParsedCommand::parse(&within)
                .and_then(|p| p.get_tree_sitter_analysis().cloned())
                .is_some()
        );
        assert_eq!(
            ParsedCommand::parse(&past).and_then(|p| p.get_tree_sitter_analysis().cloned()),
            None
        );
    }

    /// The trees the parser builds in a loop, at the depth bound and at their
    /// deepest within CC's 10,000-unit command length, on the smallest stack
    /// the permission check runs on in production (`ast.rs`
    /// `MAX_WALK_DEPTH`). Without [`MAX_TREE_DEPTH`] the deepest ones
    /// overflow 2 MiB in a debug build, which aborts the process, so the test
    /// runs in a child process.
    #[test]
    fn deep_trees_walk_or_fall_back_on_the_smallest_production_stack() {
        if !crate::utils::test_env::in_child_process(
            module_path!(),
            "deep_trees_walk_or_fall_back_on_the_smallest_production_stack",
            &[],
        ) {
            return;
        }
        let results = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut results = Vec::new();
                for link in ["a&&", "a||", "a>b&&", "a 2>b | ", "a&&b|", "a|b&&"] {
                    let chain = |n: usize| format!("{}a", link.repeat(n));
                    let mut n = 1;
                    while depth(&chain(n + 1)) <= MAX_TREE_DEPTH {
                        n += 1;
                    }
                    let at_bound = chain(n);
                    let deepest = chain((10_000 - 1) / link.len());
                    for command in [at_bound, deepest] {
                        let parsed = build_parsed_command_from_root(&command, &root(&command));
                        let walked = super::super::parser::parse_command(&command).is_some();
                        results.push((
                            link,
                            command.len(),
                            parsed.get_tree_sitter_analysis().is_some(),
                            walked,
                        ));
                    }
                }
                results
            })
            .unwrap()
            .join()
            .unwrap();
        for (link, len, tree, walked) in results {
            let deepest = len > 9_000;
            assert_eq!((tree, walked), (!deepest, !deepest), "{link:?} {len}");
        }
    }
}
