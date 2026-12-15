//! Maps to: CC `utils/bash/parser.ts:1-230`. CC's build-feature checks inside
//! `parseCommand` (`TREE_SITTER_BASH`, `:65`) and `parseCommandRaw`
//! (`TREE_SITTER_BASH || TREE_SITTER_BASH_SHADOW`, `:108`) are left to the
//! callers, which read `FeatureFlag::TreeSitterBash` and
//! `FeatureFlag::TreeSitterBashShadow` (`bash_permissions.rs`,
//! `parsed_command.rs`, the Bash hook matcher in `bash_tool/mod.rs`).

use super::bash_parser::{ParseAbort, TsNode, ensure_parser_initialized, get_parser_module};

/// Maps to: CC `parser.ts:10` `Node`.
pub type Node<'a> = TsNode<'a>;

/// Maps to: CC `parser.ts:12-17` `ParsedCommandData`. CC's `commandNode` is
/// a reference into `rootNode`; here it is a copy of that subtree, which reads
/// the same because nothing changes a tree after the parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommandData<'a> {
    pub root_node: Node<'a>,
    pub env_vars: Vec<&'a str>,
    pub command_node: Option<Node<'a>>,
    pub original_command: &'a str,
}

/// Maps to: CC `parser.ts:19` `MAX_COMMAND_LENGTH`, in UTF-16 code units.
/// Crate-visible for the Bash permission check's own parse
/// (`bash_permissions.rs#segment_rules`), which keeps CC's bound.
pub(crate) const MAX_COMMAND_LENGTH: usize = 10_000;

/// Maps to: CC `parser.ts:20-28` `DECLARATION_COMMANDS`.
const DECLARATION_COMMANDS: [&str; 7] = [
    "export", "declare", "typeset", "readonly", "local", "unset", "unsetenv",
];

/// Maps to: CC `parser.ts:29` `ARGUMENT_TYPES`.
const ARGUMENT_TYPES: [&str; 4] = ["word", "string", "raw_string", "number"];

/// Maps to: CC `parser.ts:30-33` `SUBSTITUTION_TYPES`.
const SUBSTITUTION_TYPES: [&str; 2] = ["command_substitution", "process_substitution"];

/// Maps to: CC `parser.ts:34` `COMMAND_TYPES`.
const COMMAND_TYPES: [&str; 2] = ["command", "declaration_command"];

/// Maps to: CC `parseCommandRaw`'s `Node | null | typeof PARSE_ABORTED`
/// (`parser.ts:114`). `ParseAborted` is CC's `PARSE_ABORTED` sentinel
/// (`:96`), with the Rust-only reason the parser gives
/// (`bash_parser.rs#ParseAbort`).
#[derive(Debug)]
pub enum ParseCommandRawResult<'a> {
    Parsed(Node<'a>),
    Unavailable,
    ParseAborted(ParseAbort),
}

/// Maps to: CC `parser.ts:41-49` `logLoadOnce`.
fn log_load_once(success: bool) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        crate::utils::debug::log_for_debugging(if success {
            "tree-sitter: native module loaded"
        } else {
            "tree-sitter: unavailable"
        });
        crate::services::analytics::log_event(
            "tengu_tree_sitter_load",
            serde_json::json!({ "success": success }),
        );
    });
}

/// Maps to: CC `parser.ts:46-54` `ensureInitialized`. The parser needs no
/// initialization ([`ensure_parser_initialized`]); CC's feature check is the
/// caller's.
pub async fn ensure_initialized() {
    ensure_parser_initialized().await;
}

/// Maps to: CC `parser.ts:56-84` `parseCommand`. CC's
/// `await ensureParserInitialized()` resolves at once and has no
/// counterpart in this synchronous function.
///
/// CC's `catch` returns `null` when `findCommandNode`, which recurses once
/// per tree level, throws a JS stack overflow. A Rust stack overflow cannot
/// be caught and aborts the process, so a tree deeper than
/// `parsed_command.rs#MAX_TREE_DEPTH` returns `None` before the walk
/// (DEVIATION, measured there).
pub fn parse_command(command: &str) -> Option<ParsedCommandData<'_>> {
    if command.is_empty() || command.encode_utf16().count() > MAX_COMMAND_LENGTH {
        return None;
    }
    let module = get_parser_module();
    log_load_once(module.is_some());
    let module = module?;
    let root_node = (module.parse)(command, None).ok()?;
    if super::parsed_command::exceeds_tree_depth(&root_node) {
        return None;
    }
    let command_node = find_command_node(&root_node, None).cloned();
    let env_vars = extract_env_vars(command_node.as_ref());
    Some(ParsedCommandData {
        root_node,
        env_vars,
        command_node,
        original_command: command,
    })
}

/// Maps to: CC `parser.ts:107-148` `parseCommandRaw`. CC also returns `null`
/// when both `TREE_SITTER_BASH` and `TREE_SITTER_BASH_SHADOW` are off;
/// Cometix's callers decide that before calling, on the two build features
/// (`bash_permissions.rs`, which also leaves the tree out under the shadow,
/// and `bash_tool/mod.rs`). The
/// module's `parse` returns `Err` where CC's returns `null` (a node budget,
/// deadline or depth abort); CC's `catch` (`panic: true`) has no counterpart,
/// as the port's parse does not throw.
pub fn parse_command_raw(command: &str) -> ParseCommandRawResult<'_> {
    if command.is_empty() || command.encode_utf16().count() > MAX_COMMAND_LENGTH {
        return ParseCommandRawResult::Unavailable;
    }
    let module = get_parser_module();
    log_load_once(module.is_some());
    let Some(module) = module else {
        return ParseCommandRawResult::Unavailable;
    };
    match (module.parse)(command, None) {
        Ok(root) => ParseCommandRawResult::Parsed(root),
        // SECURITY: the module loaded; `Err` is a node budget, deadline or
        // depth abort. Fail closed (too-complex), not the legacy path.
        Err(abort) => {
            crate::services::analytics::log_event(
                "tengu_tree_sitter_parse_abort",
                serde_json::json!({
                    "cmdLength": command.encode_utf16().count(),
                    "panic": false,
                }),
            );
            ParseCommandRawResult::ParseAborted(abort)
        }
    }
}

/// Maps to: CC `parser.ts:138-173` `findCommandNode`.
fn find_command_node<'n, 'a>(
    node: &'n Node<'a>,
    parent: Option<&'n Node<'a>>,
) -> Option<&'n Node<'a>> {
    if COMMAND_TYPES.contains(&node.r#type) {
        return Some(node);
    }

    // Variable assignment followed by command
    if node.r#type == "variable_assignment"
        && let Some(parent) = parent
    {
        return parent.children.iter().find(|child| {
            COMMAND_TYPES.contains(&child.r#type) && child.start_index > node.start_index
        });
    }

    // Pipeline: recurse into first child (which may be a redirected_statement)
    if node.r#type == "pipeline" {
        for child in &node.children {
            if let Some(result) = find_command_node(child, Some(node)) {
                return Some(result);
            }
        }
        return None;
    }

    // Redirected statement: find the command inside
    if node.r#type == "redirected_statement" {
        return node
            .children
            .iter()
            .find(|child| COMMAND_TYPES.contains(&child.r#type));
    }

    // Recursive search
    for child in &node.children {
        if let Some(result) = find_command_node(child, Some(node)) {
            return Some(result);
        }
    }

    None
}

/// Maps to: CC `parser.ts:175-187` `extractEnvVars`.
fn extract_env_vars<'a>(command_node: Option<&Node<'a>>) -> Vec<&'a str> {
    let Some(command_node) = command_node.filter(|node| node.r#type == "command") else {
        return Vec::new();
    };

    let mut env_vars = Vec::new();
    for child in &command_node.children {
        if child.r#type == "variable_assignment" {
            env_vars.push(child.text);
        } else if child.r#type == "command_name" || child.r#type == "word" {
            break;
        }
    }
    env_vars
}

/// Maps to: CC `parser.ts:189-222` `extractCommandArguments`. CC's caller
/// (`prefix.ts`, `getCommandPrefixStatic`) is not ported yet.
pub fn extract_command_arguments<'a>(command_node: &Node<'a>) -> Vec<&'a str> {
    // Declaration commands
    if command_node.r#type == "declaration_command" {
        return match command_node.children.first() {
            Some(first_child) if DECLARATION_COMMANDS.contains(&first_child.text) => {
                vec![first_child.text]
            }
            _ => Vec::new(),
        };
    }

    let mut args = Vec::new();
    let mut found_command_name = false;

    for child in &command_node.children {
        if child.r#type == "variable_assignment" {
            continue;
        }

        // Command name
        if child.r#type == "command_name" || (!found_command_name && child.r#type == "word") {
            found_command_name = true;
            args.push(child.text);
            continue;
        }

        // Arguments
        if ARGUMENT_TYPES.contains(&child.r#type) {
            args.push(strip_quotes(child.text));
        } else if SUBSTITUTION_TYPES.contains(&child.r#type) {
            break;
        }
    }
    args
}

/// Maps to: CC `parser.ts:224-230` `stripQuotes`. CC compares the first and
/// last UTF-16 code units with ASCII quotes, which holds exactly when the
/// first and last bytes are those quotes; `slice(1, -1)` then drops one byte
/// at each end.
fn strip_quotes(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &text[1..text.len() - 1]
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `parser.ts:114-133`: `null` for an empty or over-long command,
    /// `PARSE_ABORTED` when the parser stops, the tree otherwise.
    #[test]
    fn raw_parser_distinguishes_unavailable_aborted_and_tree() {
        assert!(matches!(
            parse_command_raw(""),
            ParseCommandRawResult::Unavailable
        ));
        assert!(matches!(
            parse_command_raw(&"x".repeat(MAX_COMMAND_LENGTH + 1)),
            ParseCommandRawResult::Unavailable
        ));
        // The limit counts UTF-16 code units: 5,000 emoji are 10,000.
        assert!(matches!(
            parse_command_raw(&"\u{1f600}".repeat(5_000)),
            ParseCommandRawResult::Parsed(_)
        ));
        assert!(matches!(
            parse_command_raw(&format!("{}x", "\u{1f600}".repeat(5_000))),
            ParseCommandRawResult::Unavailable
        ));
        let ParseCommandRawResult::Parsed(root) = parse_command_raw("printf ok") else {
            panic!("printf ok parses");
        };
        assert_eq!((root.r#type, root.text), ("program", "printf ok"));
        // CC's parser accepts the unclosed quote; tree-sitter reported an
        // ERROR here.
        assert!(matches!(
            parse_command_raw("echo 'unterminated"),
            ParseCommandRawResult::Parsed(_)
        ));
        assert!(matches!(
            parse_command_raw(&format!("{}x", "( ".repeat(15))),
            ParseCommandRawResult::ParseAborted(ParseAbort::Depth)
        ));
        assert!(matches!(
            parse_command_raw(&format!("{}x", "a;".repeat(4_999))),
            ParseCommandRawResult::Parsed(_)
        ));
    }
}
