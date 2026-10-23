//! Maps to: CC `utils/bash/parser.ts:1-230`, the parts the permission AST
//! path uses: `Node`, `MAX_COMMAND_LENGTH`, `PARSE_ABORTED` and
//! `parseCommandRaw`. `parseCommand` and its tree helpers serve
//! `ParsedCommand`, which still parses with tree-sitter until T10a-6b-2
//! ([`parse_command_raw_tree_sitter`]).

use super::bash_parser::{ParseAbort, TsNode, get_parser_module};

/// Maps to: CC `parser.ts:10` `Node`.
pub type Node<'a> = TsNode<'a>;

/// Maps to: CC `parser.ts:19` `MAX_COMMAND_LENGTH`, in UTF-16 code units.
const MAX_COMMAND_LENGTH: usize = 10_000;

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

/// Maps to: CC `parser.ts:107-148` `parseCommandRaw`. CC also returns `null`
/// when `TREE_SITTER_BASH` is off; Cometix's callers decide that by the build
/// audience before calling (`bash_permissions.rs`, `bash_tool/mod.rs`). The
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

// ───────── tree-sitter, for `ParsedCommand` only (removed in T10a-6b-2) ─────────

/// Transitional, not CC's: the tree-sitter result `parsed_command.rs` still
/// takes until T10a-6b-2 moves it to [`parse_command_raw`]. Removed then.
#[derive(Debug)]
pub enum TreeSitterParseResult {
    Parsed(tree_sitter::Tree),
    Unavailable,
    ParseAborted,
}

/// Transitional, not CC's: the tree-sitter parse behind
/// `ParsedCommand::parse` until T10a-6b-2, with [`parse_command_raw`]'s
/// length check. Removed then.
pub fn parse_command_raw_tree_sitter(command: &str) -> TreeSitterParseResult {
    if command.is_empty() || command.encode_utf16().count() > MAX_COMMAND_LENGTH {
        return TreeSitterParseResult::Unavailable;
    }
    match super::bash_parser::parse(command) {
        Ok(Some(tree)) => TreeSitterParseResult::Parsed(tree),
        Ok(None) => TreeSitterParseResult::ParseAborted,
        Err(_) => TreeSitterParseResult::Unavailable,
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
