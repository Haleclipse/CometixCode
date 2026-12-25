//! Maps to CC `tools/ToolSearchTool/constants.ts` and `prompt.ts`.

pub const TOOL_SEARCH_TOOL_NAME: &str = "ToolSearch";

const PROMPT_HEAD: &str =
    "Fetches full schema definitions for deferred tools so they can be called.\n\n";
const PROMPT_TAIL: &str = " Until fetched, only the name is known — there is no parameter schema, so the tool cannot be invoked. This tool takes a query, matches it against the deferred tool list, and returns the matched tools' complete JSONSchema definitions inside a <functions> block. Once a tool's schema appears in that result, it is callable exactly like any tool defined at the top of the prompt.\n\nResult format: each matched tool appears as one <function>{\"description\": \"...\", \"name\": \"...\", \"parameters\": {...}}</function> line inside the <functions> block — the same encoding as the tool list at the top of this prompt.\n\nQuery forms:\n- \"select:Read,Edit,Grep\" — fetch these exact tools by name\n- \"notebook jupyter\" — keyword search, up to max_results best matches\n- \"+slack send\" — require \"slack\" in the name, rank by remaining terms";

/// Maps to CC `getToolLocationHint()`.
/// Cometix uses the hardcoded feature-switch collection rather than GrowthBook.
fn tool_location_hint() -> &'static str {
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Prompts,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::DeferredToolsDelta,
    ) {
        "Deferred tools appear by name in <system-reminder> messages."
    } else {
        "Deferred tools appear by name in <available-deferred-tools> messages."
    }
}

pub fn get_prompt() -> String {
    format!("{PROMPT_HEAD}{}{PROMPT_TAIL}", tool_location_hint())
}

/// Maps to CC `tools/ToolSearchTool/prompt.ts` `isDeferredTool(...)`.
///
/// Built-in behavior metadata is consumed from the active ToolCall registry;
/// the name fallback preserves deferred tools whose behavior port has not yet
/// implemented `should_defer`. `ToolSearch`, `Agent`, and
/// `Brief`/`SendUserMessage` remain eager like CC.
pub fn is_deferred_tool(tool: &crate::types::tools::Tool) -> bool {
    // An explicit opt-out, checked before any other rule (`prompt.ts:63-65`).
    if tool.always_load {
        return false;
    }
    if tool.name == TOOL_SEARCH_TOOL_NAME || tool.name == "Agent" || tool.name == "SendUserMessage"
    {
        return false;
    }
    if tool.is_mcp {
        return true;
    }
    if crate::services::tools::tool_execution::find_tool_call(&tool.name)
        .is_some_and(|call| call.should_defer())
    {
        return true;
    }
    matches!(
        tool.name.as_str(),
        "AskUserQuestion"
            | "NotebookEdit"
            | "ExitPlanMode"
            | "EnterPlanMode"
            | "EnterWorktree"
            | "ExitWorktree"
            | "TaskOutput"
            | "TaskStop"
            | "TaskCreate"
            | "TaskGet"
            | "TaskUpdate"
            | "TaskList"
            | "TodoWrite"
            | "LSP"
            | "ListMcpResourcesTool"
            | "ReadMcpResourceTool"
            | "Config"
            | "WebFetch"
            | "WebSearch"
            | "SendMessage"
            | "TeamCreate"
            | "TeamDelete"
            | "CronCreate"
            | "CronDelete"
            | "CronList"
            | "RemoteTrigger"
    )
}

/// Maps to CC `tools/ToolSearchTool/prompt.ts:111-117`
/// `formatDeferredToolLine(tool)`: one line of the deferred-tool list — the
/// tool's name; search hints are not rendered.
pub fn format_deferred_tool_line(tool: &crate::types::tools::Tool) -> String {
    tool.name.clone()
}
