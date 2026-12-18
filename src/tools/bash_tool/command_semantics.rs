//! Maps to: CC `tools/BashTool/commandSemantics.ts`.
//!
//! Exit-code interpretation only. Like the CC source, this is heuristic and is
//! not used for permission/security decisions.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInterpretation {
    pub is_error: bool,
    pub message: Option<String>,
}

/// Maps to CC `interpretCommandResult(command, exitCode, stdout, stderr)`.
pub fn interpret_command_result(
    command: &str,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
) -> CommandInterpretation {
    let _ = (stdout, stderr);
    match heuristically_extract_base_command(command).as_str() {
        "grep" | "rg" => CommandInterpretation {
            is_error: exit_code >= 2,
            message: (exit_code == 1).then(|| "No matches found".to_string()),
        },
        "find" => CommandInterpretation {
            is_error: exit_code >= 2,
            message: (exit_code == 1).then(|| "Some directories were inaccessible".to_string()),
        },
        "diff" => CommandInterpretation {
            is_error: exit_code >= 2,
            message: (exit_code == 1).then(|| "Files differ".to_string()),
        },
        "test" | "[" => CommandInterpretation {
            is_error: exit_code >= 2,
            message: (exit_code == 1).then(|| "Condition is false".to_string()),
        },
        _ => CommandInterpretation {
            is_error: exit_code != 0,
            message: (exit_code != 0).then(|| format!("Command failed with exit code {exit_code}")),
        },
    }
}

/// Maps to CC local `extractBaseCommand(command)` (`commandSemantics.ts:
/// 104-106`): `command.trim().split(/\s+/)[0] || ''`, ECMAScript whitespace.
pub fn extract_base_command(command: &str) -> String {
    use crate::utils::string_utils::{JsTrim, is_js_whitespace};
    command
        .js_trim()
        .split(is_js_whitespace)
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Maps to CC local `heuristicallyExtractBaseCommand(command)` (`:112-119`):
/// `segments[segments.length - 1] || command`, so only an empty last segment
/// (or none) falls back to the whole command; a blank one stays and yields
/// `''`.
pub fn heuristically_extract_base_command(command: &str) -> String {
    let segments = crate::utils::bash::commands::split_command_deprecated(command);
    let last_command = segments
        .last()
        .map(String::as_str)
        .filter(|segment| !segment.is_empty())
        .unwrap_or(command);
    extract_base_command(last_command)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `extractBaseCommand` trims and splits by ECMAScript whitespace:
    /// U+FEFF is whitespace there, U+0085 is not.
    #[test]
    fn the_base_command_is_split_by_ecmascript_whitespace_like_official() {
        assert_eq!(extract_base_command("\u{feff} grep\u{a0}-r x"), "grep");
        assert_eq!(extract_base_command("\u{85}grep x"), "\u{85}grep");
        assert_eq!(extract_base_command("   "), "");
    }
}
