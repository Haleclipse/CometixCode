//! Maps to: CC `services/extractMemories/extractMemories.ts`, for
//! `createAutoMemCanUseTool`, the forked agent's permission check that
//! auto-dream shares with memory extraction.
//!
//! The extraction itself (`initExtractMemories`, `executeExtractMemories`,
//! `drainPendingExtraction`) is not ported: it runs only under
//! `isExtractModeActive()` (`memdir/paths.ts:69-77`), whose GrowthBook gate
//! `tengu_passport_quail` is off here.

use crate::tool::CanUseToolCallback;
use crate::types::permissions::{PermissionDecision, PermissionDecisionReason};
use crate::types::tools::Tool;

/// CC `tools/REPLTool/constants.ts:11` `REPL_TOOL_NAME`; the tool itself is
/// not ported, so the name has no Rust owner.
const REPL_TOOL_NAME: &str = "REPL";

/// CC `extractMemories.ts:200-203`, the Bash denial's reason.
const READ_ONLY_BASH_DENIAL: &str = "Only read-only shell commands are permitted in this context (ls, find, grep, cat, stat, wc, head, tail, and similar)";

/// Maps to: CC `extractMemories.ts:154-164` `denyAutoMemTool`.
fn deny_auto_mem_tool(tool: &Tool, reason: String) -> PermissionDecision {
    crate::utils::debug::log_for_debugging(&format!("[autoMem] denied {}: {reason}", tool.name));
    // `sanitizeToolNameForAnalytics` (`services/analytics/metadata.ts:70-77`).
    let tool_name = if tool.name.starts_with("mcp__") {
        "mcp_tool"
    } else {
        tool.name.as_str()
    };
    crate::services::analytics::log_event(
        "tengu_auto_mem_tool_denied",
        serde_json::json!({ "tool_name": tool_name }),
    );
    PermissionDecision::Deny {
        message: reason.clone(),
        decision_reason: PermissionDecisionReason::Other { reason },
        tool_use_id: None,
    }
}

/// `{ behavior: 'allow', updatedInput: input }`.
fn allow(input: &serde_json::Value) -> PermissionDecision {
    PermissionDecision::Allow {
        updated_input: Some(input.clone()),
        user_modified: None,
        decision_reason: None,
        tool_use_id: None,
        accept_feedback: None,
        content_blocks: Vec::new(),
    }
}

/// Maps to: CC `extractMemories.ts:171-222` `createAutoMemCanUseTool`:
/// allows Read/Grep/Glob (unrestricted), read-only Bash commands, and
/// Edit/Write only for paths within the auto-memory directory. Shared by
/// extractMemories and autoDream.
pub fn create_auto_mem_can_use_tool(memory_dir: &str) -> CanUseToolCallback {
    use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
    use crate::tools::file_edit_tool::constants::FILE_EDIT_TOOL_NAME;
    use crate::tools::file_read_tool::prompt::FILE_READ_TOOL_NAME;
    use crate::tools::file_write_tool::prompt::FILE_WRITE_TOOL_NAME;
    use crate::tools::glob_tool::prompt::GLOB_TOOL_NAME;
    use crate::tools::grep_tool::prompt::GREP_TOOL_NAME;

    let memory_dir = memory_dir.to_owned();
    CanUseToolCallback::new(
        move |tool, input, _context, _assistant, _tool_use_id, _forced| {
            // Allow REPL — when REPL mode is enabled (ant-default), primitive tools
            // are hidden from the tool list so the forked agent calls REPL instead.
            // REPL's VM context re-invokes this canUseTool for each inner primitive
            // (toolWrappers.ts createToolWrapper), so the Read/Bash/Edit/Write checks
            // below still gate the actual file and shell operations. Giving the fork a
            // different tool list would break prompt cache sharing (tools are part of
            // the cache key — see CacheSafeParams in forkedAgent.ts).
            if tool.name == REPL_TOOL_NAME {
                return allow(input);
            }

            // Allow Read/Grep/Glob unrestricted — all inherently read-only
            if tool.name == FILE_READ_TOOL_NAME
                || tool.name == GREP_TOOL_NAME
                || tool.name == GLOB_TOOL_NAME
            {
                return allow(input);
            }

            // Allow Bash only for commands that pass BashTool.isReadOnly.
            // `tool` IS BashTool here — no static import needed.
            if tool.name == BASH_TOOL_NAME {
                // `tool.inputSchema.safeParse(input)`, then `tool.isReadOnly`.
                let read_only = crate::services::tools::tool_execution::tool_input_schema(tool)
                    .zip(crate::services::tools::tool_execution::find_tool_call(
                        &tool.name,
                    ))
                    .is_some_and(|(schema, bash)| {
                        crate::utils::zod::safe_parse(schema, input)
                            .is_ok_and(|parsed| bash.is_read_only(&parsed))
                    });
                if read_only {
                    return allow(input);
                }
                return deny_auto_mem_tool(tool, READ_ONLY_BASH_DENIAL.to_string());
            }

            if (tool.name == FILE_EDIT_TOOL_NAME || tool.name == FILE_WRITE_TOOL_NAME)
                && input.get("file_path").is_some()
            {
                if let Some(file_path) = input["file_path"].as_str() {
                    if crate::memdir::paths::is_auto_mem_path(std::path::Path::new(file_path)) {
                        return allow(input);
                    }
                }
            }

            deny_auto_mem_tool(
                tool,
                format!(
                    "only {FILE_READ_TOOL_NAME}, {GREP_TOOL_NAME}, {GLOB_TOOL_NAME}, read-only {BASH_TOOL_NAME}, and {FILE_EDIT_TOOL_NAME}/{FILE_WRITE_TOOL_NAME} within {memory_dir} are allowed"
                ),
            )
        },
    )
}
