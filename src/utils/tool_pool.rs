//! Maps to: CC `utils/toolPool.ts`.
//!
//! The React-free half of tool-pool assembly. CC keeps `mergeAndFilterTools`
//! here (not in `hooks/useMergedTools.ts`) so `cli/print.ts` can import it
//! without pulling react/ink into the SDK module graph (`toolPool.ts:47-50`);
//! the port mirrors that split so both the REPL and the headless
//! `QueryEngine` path share one sort/dedupe/coordinator-filter routine.

use crate::constants::tools::COORDINATOR_MODE_ALLOWED_TOOLS;
use crate::types::permissions::PermissionMode;
use crate::types::tools::Tool;

/// Maps to: CC `utils/toolPool.ts:11-14` `PR_ACTIVITY_TOOL_SUFFIXES`.
///
/// "MCP tool name suffixes for PR activity subscription. These are lightweight
/// orchestration actions the coordinator calls directly rather than delegating
/// to workers. Matched by suffix since the MCP server name prefix may vary."
const PR_ACTIVITY_TOOL_SUFFIXES: &[&str] = &["subscribe_pr_activity", "unsubscribe_pr_activity"];

/// Maps to: CC `utils/toolPool.ts:16-18` `isPrActivitySubscriptionTool`.
pub fn is_pr_activity_subscription_tool(name: &str) -> bool {
    PR_ACTIVITY_TOOL_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// Maps to: CC `utils/toolPool.ts:35-41` `applyCoordinatorToolFilter`.
///
/// "Filters a tool array to the set allowed in coordinator mode. Shared
/// between the REPL path (mergeAndFilterTools) and the headless path
/// (main.tsx) so both stay in sync. PR activity subscription tools are always
/// allowed since subscription management is orchestration."
pub fn apply_coordinator_tool_filter(tools: Vec<Tool>) -> Vec<Tool> {
    tools
        .into_iter()
        .filter(|tool| {
            COORDINATOR_MODE_ALLOWED_TOOLS.contains(tool.name.as_str())
                || is_pr_activity_subscription_tool(&tool.name)
        })
        .collect()
}

/// Maps to: CC `utils/toolPool.ts:55-78` `mergeAndFilterTools`.
///
/// "Pure function that merges tool pools and applies coordinator mode
/// filtering."
///
/// * `initial_tools` — CC `initialTools`: extra tools to include (built-in +
///   startup MCP from props / the headless `tools` argument). They "take
///   precedence in deduplication" (`:64-66`) — `uniqBy` keeps the first
///   occurrence, and `initialTools` come first in the concatenation.
/// * `assembled` — CC `assembled`: the `assembleToolPool` output (built-in +
///   deny-filtered MCP, deduped).
/// * `mode` — CC `mode: ToolPermissionContext['mode']`. Declared in the
///   signature and never read in the body (`:59-78`); kept for parity so call
///   sites line up with `print.ts:1480-1484` and `useMergedTools.ts`.
///
/// The sort is a partition-sort, NOT a flat sort (`:67-70`): "built-ins must
/// stay a contiguous prefix for the server's cache policy" — the server's
/// `claude_code_system_cache_policy` drops a global cache breakpoint after the
/// last prefix-matched built-in tool (`tools.ts:354-359`), so an MCP tool
/// sorting between two built-ins would invalidate every downstream cache key.
/// Both halves use CC's `byName` (`:69`, `localeCompare`) via
/// [`crate::tools::compare_tool_names`].
pub fn merge_and_filter_tools(
    initial_tools: &[Tool],
    assembled: Vec<Tool>,
    _mode: PermissionMode,
) -> Vec<Tool> {
    // Maps to `:65-66` `uniqBy([...initialTools, ...assembled], 'name')`.
    let mut seen = std::collections::HashSet::new();
    let merged = initial_tools
        .iter()
        .cloned()
        .chain(assembled)
        .filter(|tool| seen.insert(tool.name.clone()))
        .collect::<Vec<_>>();
    // Maps to `:64-70` `partition(..., isMcpTool)` + `[...builtIn.sort(byName),
    // ...mcp.sort(byName)]`.
    let (mcp, mut built_in): (Vec<Tool>, Vec<Tool>) = merged
        .into_iter()
        .partition(crate::services::mcp::utils::is_mcp_tool);
    let mut mcp = mcp;
    built_in.sort_by(|left, right| crate::tools::compare_tool_names(&left.name, &right.name));
    mcp.sort_by(|left, right| crate::tools::compare_tool_names(&left.name, &right.name));
    let tools = built_in.into_iter().chain(mcp).collect::<Vec<_>>();

    // Maps to `:72-76`: `feature('COORDINATOR_MODE') && isCoordinatorMode()` —
    // `is_coordinator_mode` already folds the build-audience gate in.
    if crate::coordinator::coordinator_mode::is_coordinator_mode() {
        return apply_coordinator_tool_filter(tools);
    }

    tools
}
