//! Bash syntax-tree analysis for the security validators.
//!
//! Maps to: CC `utils/bash/treeSitterAnalysis.ts:1-507`. CC kept the name
//! from the tree-sitter grammar its parser's trees are shaped after; the trees
//! here are those of CC's own parser (`bash_parser.rs`). Security policy
//! remains with the consumers.
//!
//! The trees' offsets are UTF-8 bytes, while CC indexes the command with them
//! as a JS string, by UTF-16 code unit (`command[i]`, `String#slice`). The
//! quote context keeps that: it works on the command's UTF-16 code units and
//! returns them as a string, a lone surrogate becoming U+FFFD.

use super::parser::Node;

/// Maps to: CC `treeSitterAnalysis.ts:21-28` `QuoteContext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuoteContext {
    pub with_double_quotes: String,
    pub fully_unquoted: String,
    pub unquoted_keep_quote_chars: String,
}

/// Maps to: CC `treeSitterAnalysis.ts:30-43` `CompoundStructure`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompoundStructure {
    pub has_compound_operators: bool,
    pub has_pipeline: bool,
    pub has_subshell: bool,
    pub has_command_group: bool,
    pub operators: Vec<String>,
    pub segments: Vec<String>,
}

/// Maps to: CC `treeSitterAnalysis.ts:45-56` `DangerousPatterns`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DangerousPatterns {
    pub has_command_substitution: bool,
    pub has_process_substitution: bool,
    pub has_parameter_expansion: bool,
    pub has_heredoc: bool,
    pub has_comment: bool,
}

/// Maps to: CC `treeSitterAnalysis.ts:58-64` `TreeSitterAnalysis`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeSitterAnalysis {
    pub quote_context: QuoteContext,
    pub compound_structure: CompoundStructure,
    pub has_actual_operator_nodes: bool,
    pub dangerous_patterns: DangerousPatterns,
}

type Span = (usize, usize);

/// Maps to: CC `treeSitterAnalysis.ts:66-71` `QuoteSpans`.
#[derive(Default)]
struct QuoteSpans {
    raw: Vec<Span>,     // raw_string (single-quoted)
    ansi_c: Vec<Span>,  // ansi_c_string ($'...')
    double: Vec<Span>,  // string (double-quoted)
    heredoc: Vec<Span>, // quoted heredoc_redirect
}

/// Maps to: CC `treeSitterAnalysis.ts:73-137` `collectQuoteSpans`.
fn collect_quote_spans(node: &Node<'_>, out: &mut QuoteSpans, in_double: bool) {
    match node.r#type {
        "raw_string" => {
            out.raw.push((node.start_index, node.end_index));
            return; // literal body, no nested quotes possible
        }
        "ansi_c_string" => {
            out.ansi_c.push((node.start_index, node.end_index));
            return; // literal body
        }
        "string" => {
            // Only collect the outermost string (matches old per-type walk
            // which stops at first match). Recurse regardless — a nested
            // $(cmd 'x') inside "..." has a real inner raw_string.
            if !in_double {
                out.double.push((node.start_index, node.end_index));
            }
            for child in &node.children {
                collect_quote_spans(child, out, true);
            }
            return;
        }
        "heredoc_redirect" => {
            // Quoted heredocs (<<'EOF', <<"EOF", <<\EOF): literal body.
            // Unquoted (<<EOF) expands $()/${} — the body can contain
            // $(cmd 'x') whose inner '...' IS a real raw_string node.
            // Detection: heredoc_start text starts with '/"/\\
            // `child.text[0]` is the first UTF-16 code unit, compared with
            // ASCII characters, as the first byte is here.
            let mut is_quoted = false;
            for child in &node.children {
                if child.r#type == "heredoc_start" {
                    let first = child.text.as_bytes().first();
                    is_quoted = matches!(first, Some(b'\'' | b'"' | b'\\'));
                    break;
                }
            }
            if is_quoted {
                out.heredoc.push((node.start_index, node.end_index));
                return; // literal body, no nested quote nodes
            }
            // Unquoted: recurse into heredoc_body → command_substitution →
            // inner quote nodes.
        }
        _ => {}
    }

    for child in &node.children {
        collect_quote_spans(child, out, in_double);
    }
}

/// Maps to: CC `treeSitterAnalysis.ts:139-150` `buildPositionSet`, as a
/// table over the command's `length` UTF-16 code units, the only positions
/// CC looks up.
fn build_position_set(spans: &[Span], length: usize) -> Vec<bool> {
    let mut set = vec![false; length];
    for &(start, end) in spans {
        for position in start..end.min(length) {
            set[position] = true;
        }
    }
    set
}

/// Maps to: CC `treeSitterAnalysis.ts:152-172` `dropContainedSpans`.
fn drop_contained_spans<T: Copy>(spans: &[T], span: impl Fn(&T) -> Span) -> Vec<T> {
    spans
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            let s = span(s);
            !spans.iter().enumerate().any(|(j, other)| {
                let other = span(other);
                j != *i && other.0 <= s.0 && other.1 >= s.1 && (other.0 < s.0 || other.1 > s.1)
            })
        })
        .map(|(_, s)| *s)
        .collect()
}

/// JS `String#slice(start, end)` on UTF-16 code units: indices clamped to the
/// string, empty when the end is at or before the start.
fn js_slice(units: &[u16], start: usize, end: usize) -> &[u16] {
    let (start, end) = (start.min(units.len()), end.min(units.len()));
    if end <= start {
        &[]
    } else {
        &units[start..end]
    }
}

fn from_utf16_lossy(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|result| result.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Maps to: CC `treeSitterAnalysis.ts:174-189` `removeSpans`, on the
/// command's UTF-16 code units.
fn remove_spans(command: &[u16], spans: &[Span]) -> Vec<u16> {
    if spans.is_empty() {
        return command.to_vec();
    }

    // Drop inner spans that are fully contained in an outer one, then sort by
    // start index descending so we can splice without offset shifts. JS
    // `Array#sort` is stable, as `sort_by` is.
    let mut sorted = drop_contained_spans(spans, |s| *s);
    sorted.sort_by(|a, b| b.0.cmp(&a.0));
    let mut result = command.to_vec();
    for (start, end) in sorted {
        result = [
            js_slice(&result, 0, start),
            js_slice(&result, end, usize::MAX),
        ]
        .concat();
    }
    result
}

/// Maps to: CC `treeSitterAnalysis.ts:191-207` `replaceSpansKeepQuotes`, on
/// the command's UTF-16 code units.
fn replace_spans_keep_quotes(command: &[u16], spans: &[(usize, usize, &str, &str)]) -> Vec<u16> {
    if spans.is_empty() {
        return command.to_vec();
    }

    let mut sorted = drop_contained_spans(spans, |s| (s.0, s.1));
    sorted.sort_by(|a, b| b.0.cmp(&a.0));
    let mut result = command.to_vec();
    for (start, end, open, close) in sorted {
        // Replace content but keep the quote delimiters
        let mut next = js_slice(&result, 0, start).to_vec();
        next.extend(open.encode_utf16());
        next.extend(close.encode_utf16());
        next.extend_from_slice(js_slice(&result, end, usize::MAX));
        result = next;
    }
    result
}

/// Maps to: CC `treeSitterAnalysis.ts:209-290` `extractQuoteContext`.
pub fn extract_quote_context(root_node: &Node<'_>, command: &str) -> QuoteContext {
    // Single walk collects all quote span types at once.
    let mut spans = QuoteSpans::default();
    collect_quote_spans(root_node, &mut spans, false);
    let single_quote_spans = &spans.raw;
    let ansi_c_spans = &spans.ansi_c;
    let double_quote_spans = &spans.double;
    let quoted_heredoc_spans = &spans.heredoc;
    let all_quote_spans = [
        single_quote_spans.as_slice(),
        ansi_c_spans,
        double_quote_spans,
        quoted_heredoc_spans,
    ]
    .concat();

    let command_units = command.encode_utf16().collect::<Vec<_>>();

    // Build a set of positions that should be excluded for each output variant.
    // For withDoubleQuotes: remove single-quoted spans entirely, plus the
    // opening/closing `"` delimiters of double-quoted spans (but keep the
    // content between them).
    let single_quote_set = build_position_set(
        &[
            single_quote_spans.as_slice(),
            ansi_c_spans,
            quoted_heredoc_spans,
        ]
        .concat(),
        command_units.len(),
    );
    let mut double_quote_delim_set = vec![false; command_units.len()];
    for &(start, end) in double_quote_spans {
        // opening "
        if let Some(position) = double_quote_delim_set.get_mut(start) {
            *position = true;
        }
        // closing "
        if let Some(position) = end
            .checked_sub(1)
            .and_then(|end| double_quote_delim_set.get_mut(end))
        {
            *position = true;
        }
    }
    let mut with_double_quotes = Vec::with_capacity(command_units.len());
    for (i, &unit) in command_units.iter().enumerate() {
        if single_quote_set[i] {
            continue;
        }
        if double_quote_delim_set[i] {
            continue;
        }
        with_double_quotes.push(unit);
    }

    // fullyUnquoted: remove all quoted content
    let fully_unquoted = remove_spans(&command_units, &all_quote_spans);

    // unquotedKeepQuoteChars: remove content but keep delimiter chars
    let mut spans_with_quote_chars = Vec::new();
    for &(start, end) in single_quote_spans {
        spans_with_quote_chars.push((start, end, "'", "'"));
    }
    for &(start, end) in ansi_c_spans {
        // ansi_c_string spans include the leading $; preserve it so this
        // matches the regex path, which treats $ as unquoted preceding '.
        spans_with_quote_chars.push((start, end, "$'", "'"));
    }
    for &(start, end) in double_quote_spans {
        spans_with_quote_chars.push((start, end, "\"", "\""));
    }
    for &(start, end) in quoted_heredoc_spans {
        // Heredoc redirect spans have no inline quote delimiters — strip entirely.
        spans_with_quote_chars.push((start, end, "", ""));
    }
    let unquoted_keep_quote_chars =
        replace_spans_keep_quotes(&command_units, &spans_with_quote_chars);

    QuoteContext {
        with_double_quotes: from_utf16_lossy(&with_double_quotes),
        fully_unquoted: from_utf16_lossy(&fully_unquoted),
        unquoted_keep_quote_chars: from_utf16_lossy(&unquoted_keep_quote_chars),
    }
}

/// The variables `extractCompoundStructure`'s nested `walkTopLevel` closes
/// over (`treeSitterAnalysis.ts:301-305`).
#[derive(Default)]
struct WalkTopLevel {
    operators: Vec<String>,
    segments: Vec<String>,
    has_subshell: bool,
    has_command_group: bool,
    has_pipeline: bool,
}

impl WalkTopLevel {
    /// Maps to: CC `treeSitterAnalysis.ts:307-394` `walkTopLevel(node)`,
    /// which walks `node.children`. CC calls it on a copy of a node with one
    /// child (`{ ...node, children: [listChild] }`), which is
    /// `std::slice::from_ref(list_child)` here.
    fn walk_top_level(&mut self, children: &[Node<'_>]) {
        for child in children {
            if child.r#type == "list" {
                // list nodes contain && and || operators
                for list_child in &child.children {
                    if list_child.r#type == "&&" || list_child.r#type == "||" {
                        self.operators.push(list_child.r#type.to_string());
                    } else if list_child.r#type == "list"
                        || list_child.r#type == "redirected_statement"
                    {
                        // Nested list, or redirected_statement wrapping a list/pipeline —
                        // recurse so inner operators/pipelines are detected. For
                        // `cmd1 && cmd2 2>/dev/null && cmd3`, the redirected_statement
                        // wraps `list(cmd1 && cmd2)` — the inner `&&` would be missed
                        // without recursion.
                        self.walk_top_level(std::slice::from_ref(list_child));
                    } else if list_child.r#type == "pipeline" {
                        self.has_pipeline = true;
                        self.segments.push(list_child.text.to_string());
                    } else if list_child.r#type == "subshell" {
                        self.has_subshell = true;
                        self.segments.push(list_child.text.to_string());
                    } else if list_child.r#type == "compound_statement" {
                        self.has_command_group = true;
                        self.segments.push(list_child.text.to_string());
                    } else {
                        self.segments.push(list_child.text.to_string());
                    }
                }
            } else if child.r#type == ";" {
                self.operators.push(";".to_string());
            } else if child.r#type == "pipeline" {
                self.has_pipeline = true;
                self.segments.push(child.text.to_string());
            } else if child.r#type == "subshell" {
                self.has_subshell = true;
                self.segments.push(child.text.to_string());
            } else if child.r#type == "compound_statement" {
                self.has_command_group = true;
                self.segments.push(child.text.to_string());
            } else if child.r#type == "command"
                || child.r#type == "declaration_command"
                || child.r#type == "variable_assignment"
            {
                self.segments.push(child.text.to_string());
            } else if child.r#type == "redirected_statement" {
                // `cd ~/src && find path 2>/dev/null` — the parser wraps the ENTIRE
                // compound in a redirected_statement: program → redirected_statement →
                // (list → cmd1, &&, cmd2) + file_redirect. Same for `cmd1 | cmd2 > out`
                // (wraps pipeline) and `(cmd) > out` (wraps subshell). Recurse to
                // detect the inner structure; skip file_redirect children (redirects
                // don't affect compound/pipeline classification).
                let mut found_inner = false;
                for inner in &child.children {
                    if inner.r#type == "file_redirect" {
                        continue;
                    }
                    found_inner = true;
                    self.walk_top_level(std::slice::from_ref(inner));
                }
                if !found_inner {
                    // Standalone redirect with no body (shouldn't happen, but fail-safe)
                    self.segments.push(child.text.to_string());
                }
            } else if child.r#type == "negated_command" {
                // `! cmd` — recurse into the inner command so its structure is
                // classified (pipeline/subshell/etc.), but also record the full
                // negated text as a segment so segments.length stays meaningful.
                self.segments.push(child.text.to_string());
                self.walk_top_level(&child.children);
            } else if child.r#type == "if_statement"
                || child.r#type == "while_statement"
                || child.r#type == "for_statement"
                || child.r#type == "case_statement"
                || child.r#type == "function_definition"
            {
                // Control-flow constructs: the construct itself is one segment,
                // but recurse so inner pipelines/subshells/operators are detected.
                self.segments.push(child.text.to_string());
                self.walk_top_level(&child.children);
            }
        }
    }
}

/// Maps to: CC `treeSitterAnalysis.ts:292-411` `extractCompoundStructure`.
pub fn extract_compound_structure(root_node: &Node<'_>, command: &str) -> CompoundStructure {
    let mut walk = WalkTopLevel::default();
    walk.walk_top_level(&root_node.children);

    // If no segments found, the whole command is one segment
    if walk.segments.is_empty() {
        walk.segments.push(command.to_string());
    }

    CompoundStructure {
        has_compound_operators: !walk.operators.is_empty(),
        has_pipeline: walk.has_pipeline,
        has_subshell: walk.has_subshell,
        has_command_group: walk.has_command_group,
        operators: walk.operators,
        segments: walk.segments,
    }
}

/// Maps to: CC `treeSitterAnalysis.ts:413-443` `hasActualOperatorNodes`.
///
/// The parser reads `\;` as part of a `word` node (an argument to find), not
/// as a `;` operator, so without actual `;` operator nodes there are no
/// compound operators and `hasBackslashEscapedOperator()` can be skipped.
pub fn has_actual_operator_nodes(root_node: &Node<'_>) -> bool {
    fn walk(node: &Node<'_>) -> bool {
        // Check for operator types that indicate compound commands
        if node.r#type == ";" || node.r#type == "&&" || node.r#type == "||" {
            return true;
        }

        if node.r#type == "list" {
            // A list node means there are compound operators
            return true;
        }

        for child in &node.children {
            if walk(child) {
                return true;
            }
        }
        false
    }

    walk(root_node)
}

/// Maps to: CC `treeSitterAnalysis.ts:445-489` `extractDangerousPatterns`.
pub fn extract_dangerous_patterns(root_node: &Node<'_>) -> DangerousPatterns {
    fn walk(node: &Node<'_>, patterns: &mut DangerousPatterns) {
        match node.r#type {
            "command_substitution" => patterns.has_command_substitution = true,
            "process_substitution" => patterns.has_process_substitution = true,
            "expansion" => patterns.has_parameter_expansion = true,
            "heredoc_redirect" => patterns.has_heredoc = true,
            "comment" => patterns.has_comment = true,
            _ => {}
        }

        for child in &node.children {
            walk(child, patterns);
        }
    }

    let mut patterns = DangerousPatterns::default();
    walk(root_node, &mut patterns);
    patterns
}

/// Maps to: CC `treeSitterAnalysis.ts:491-506` `analyzeCommand`.
pub fn analyze_command(root_node: &Node<'_>, command: &str) -> TreeSitterAnalysis {
    TreeSitterAnalysis {
        quote_context: extract_quote_context(root_node, command),
        compound_structure: extract_compound_structure(root_node, command),
        has_actual_operator_nodes: has_actual_operator_nodes(root_node),
        dangerous_patterns: extract_dangerous_patterns(root_node),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tree<R>(command: &str, check: impl FnOnce(&Node<'_>) -> R) -> R {
        let module = crate::utils::bash::bash_parser::get_parser_module().expect("parser");
        let root = (module.parse)(command, None).expect("tree");
        check(&root)
    }

    #[test]
    fn analysis_keeps_source_shaped_quote_compound_and_dangerous_projections() {
        let command = "printf '%s' \"$(echo x)\" | cat && echo ${HOME} # note";
        let analysis = with_tree(command, |root| analyze_command(root, command));
        assert!(analysis.compound_structure.has_pipeline);
        assert!(analysis.compound_structure.has_compound_operators);
        assert!(analysis.has_actual_operator_nodes);
        assert!(analysis.dangerous_patterns.has_command_substitution);
        assert!(analysis.dangerous_patterns.has_parameter_expansion);
        assert!(analysis.dangerous_patterns.has_comment);
        assert!(!analysis.quote_context.fully_unquoted.contains("'%s'"));
    }

    #[test]
    fn redirected_and_utf16_analysis_matches_cc_2_1_88() {
        let unicode = "printf '—' | cat > out";
        let analysis = with_tree(unicode, |root| analyze_command(root, unicode));
        // CC consumes UTF-8 parser offsets with JS UTF-16 String indexing in
        // this projection; preserve that observable non-ASCII result exactly.
        assert_eq!(
            analysis.quote_context.with_double_quotes,
            "printf  cat > out"
        );
        assert_eq!(analysis.quote_context.fully_unquoted, "printf  cat > out");
        assert_eq!(
            analysis.quote_context.unquoted_keep_quote_chars,
            "printf '' cat > out"
        );
        assert!(analysis.compound_structure.has_pipeline);
        assert_eq!(analysis.compound_structure.segments, ["printf '—' | cat"]);

        let subshell = "(cd /tmp && pwd) > out";
        let analysis = with_tree(subshell, |root| analyze_command(root, subshell));
        assert!(analysis.compound_structure.has_subshell);
        assert!(!analysis.compound_structure.has_compound_operators);
        assert_eq!(analysis.compound_structure.operators, Vec::<String>::new());
        assert_eq!(analysis.compound_structure.segments, ["(cd /tmp && pwd)"]);

        let heredoc = "cat <<'EOF'\n$(literal)\nEOF";
        let analysis = with_tree(heredoc, |root| analyze_command(root, heredoc));
        assert_eq!(analysis.compound_structure.segments, ["cat"]);
        assert!(analysis.dangerous_patterns.has_heredoc);
        assert!(!analysis.dangerous_patterns.has_command_substitution);
    }

    #[test]
    fn escaped_find_semicolon_is_not_an_actual_operator() {
        let command = "find . -exec echo {} \\;";
        assert!(!with_tree(command, has_actual_operator_nodes));
    }

    /// CC's `walkTopLevel` (`treeSitterAnalysis.ts:307-394`) takes a node's
    /// whole `text`, redirects included, recurses into a `list` member only
    /// when it is a `list` or `redirected_statement`, and records `;` as an
    /// operator only at the top. Expected values are CC 2.1.88's under Node
    /// 24.12 and Bun 1.4.2.
    #[test]
    fn compound_structure_follows_official_walk() {
        let compound = |command: &str| {
            let c = with_tree(command, |root| extract_compound_structure(root, command));
            (
                c.operators,
                c.segments,
                c.has_compound_operators,
                c.has_pipeline,
            )
        };
        let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            compound("a > x && b > y"),
            (owned(&["&&"]), owned(&["a", "b"]), true, false)
        );
        assert_eq!(
            compound("a; b; c"),
            (owned(&[";", ";"]), owned(&["a", "b", "c"]), true, false)
        );
        assert_eq!(
            compound("cd ~/src && find path 2>/dev/null"),
            (
                owned(&["&&"]),
                owned(&["cd ~/src", "find path"]),
                true,
                false
            )
        );
        assert_eq!(
            compound("a && if b; then c; fi"),
            (
                owned(&["&&"]),
                owned(&["a", "if b; then c; fi"]),
                true,
                false
            )
        );
        assert_eq!(
            compound("a && ! b"),
            (owned(&["&&"]), owned(&["a", "! b"]), true, false)
        );
        assert_eq!(
            compound("export a=b && local c"),
            (
                owned(&["&&"]),
                owned(&["export a=b", "local c"]),
                true,
                false
            )
        );
        assert_eq!(
            compound("a | b && c | d"),
            (owned(&["&&"]), owned(&["a | b", "c | d"]), true, true)
        );
        assert_eq!(
            compound("echo a | | rm x"),
            (owned(&[]), owned(&["echo a |", "rm x"]), false, true)
        );
        assert_eq!(
            compound("cmd 2> err > out"),
            (owned(&[]), owned(&["cmd"]), false, false)
        );
        assert_eq!(
            compound("cmd\u{feff}> out"),
            (owned(&[]), owned(&["cmd\u{feff}"]), false, false)
        );
        assert_eq!(
            compound("! a | b"),
            (owned(&[]), owned(&["! a | b"]), false, true)
        );
    }

    /// CC indexes the command by UTF-16 code unit with the parser's UTF-8
    /// byte offsets (`treeSitterAnalysis.ts:258-262`, `String#slice`), so a
    /// span after a non-ASCII character lands early; a lone surrogate it
    /// leaves is U+FFFD here. Expected values are CC 2.1.88's.
    #[test]
    fn quote_context_follows_official_offsets() {
        let quotes = |command: &str| {
            let q = with_tree(command, |root| extract_quote_context(root, command));
            [
                q.with_double_quotes,
                q.fully_unquoted,
                q.unquoted_keep_quote_chars,
            ]
        };
        assert_eq!(
            quotes("A=1 B=2 cmd x 'y' \"z\" 3"),
            [
                "A=1 B=2 cmd x  z 3",
                "A=1 B=2 cmd x   3",
                "A=1 B=2 cmd x '' \"\" 3"
            ]
        );
        assert_eq!(
            quotes("echo '\u{1f600}' x '\u{1f600}'"),
            ["echo  '\u{fffd}", "echo  '\u{fffd}", "echo '' '\u{fffd}''"]
        );
        assert_eq!(quotes("cmd \"a\" 'b"), ["cmd a ", "cmd  ", "cmd \"\" ''"]);
    }
}
