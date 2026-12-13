//! Team-memory predicates used by Read/Search collapse.
//!
//! Maps to: CC `utils/teamMemoryOps.ts`. CC loads it under
//! `feature('TEAMMEM')` (`collapseReadSearch.ts:34-36`), on in the production
//! build; its callers check the feature where they use it.

pub use crate::memdir::team_mem_paths::is_team_mem_file;

/// Maps to: CC `utils/teamMemoryOps.ts:10-22` `isTeamMemorySearch`.
pub fn is_team_memory_search(tool_input: Option<&serde_json::Value>) -> bool {
    tool_input
        .and_then(serde_json::Value::as_object)
        .and_then(|input| input.get("path"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|path| is_team_mem_file(std::path::Path::new(path)))
}

/// Maps to: CC `utils/teamMemoryOps.ts:26-38` `isTeamMemoryWriteOrEdit`.
pub fn is_team_memory_write_or_edit(
    tool_name: &str,
    tool_input: Option<&serde_json::Value>,
) -> bool {
    if tool_name != crate::tools::file_write_tool::prompt::FILE_WRITE_TOOL_NAME
        && tool_name != crate::tools::file_edit_tool::FILE_EDIT_TOOL_NAME
    {
        return false;
    }
    let Some(input) = tool_input.and_then(serde_json::Value::as_object) else {
        return false;
    };
    input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|path| is_team_mem_file(std::path::Path::new(path)))
}

/// Maps to: CC `utils/teamMemoryOps.ts:42-88#appendTeamMemorySummaryParts`.
///
/// CC's sole caller is `collapseReadSearch.ts:1018`, reached only under
/// `feature('TEAMMEM')` (`:1017` `if (feature('TEAMMEM') && teamMemOps)`,
/// where `teamMemOps` is itself the TEAMMEM-conditional `require` at
/// `:34-36`, so the two conjuncts are one gate). That call site checks
/// `FeatureFlag::TeamMem`.
///
/// Part order and verb tense follow CC exactly: recall → search → write, with
/// the verb capitalised only when it opens the sentence (`parts.length === 0`)
/// and in present tense only while `isActive`.
///
/// The verb and plural ternaries are written out per branch because that is how
/// CC writes them — `:54-60`, `:68-74`, `:78-84` each inline the nested
/// conditional, and `:63`/`:85` inline `count === 1 ? 'memory' : 'memories'`.
/// They were briefly shared with `collapse_read_search.rs` as `summary_verb` /
/// `plural`, which reads like de-duplication but creates a cross-owner helper
/// with no upstream symbol behind it. Repetition is the faithful shape here.
pub fn append_team_memory_summary_parts(
    counts: &crate::utils::collapse_read_search::SearchReadMemoryCounts,
    is_active: bool,
    parts: &mut Vec<String>,
) {
    if counts.team_memory_read_count > 0 {
        let verb = if is_active {
            if parts.is_empty() {
                "Recalling"
            } else {
                "recalling"
            }
        } else if parts.is_empty() {
            "Recalled"
        } else {
            "recalled"
        };
        let count = counts.team_memory_read_count;
        let noun = if count == 1 { "memory" } else { "memories" };
        parts.push(format!("{verb} {count} team {noun}"));
    }
    if counts.team_memory_search_count > 0 {
        let verb = if is_active {
            if parts.is_empty() {
                "Searching"
            } else {
                "searching"
            }
        } else if parts.is_empty() {
            "Searched"
        } else {
            "searched"
        };
        parts.push(format!("{verb} team memories"));
    }
    if counts.team_memory_write_count > 0 {
        let verb = if is_active {
            if parts.is_empty() {
                "Writing"
            } else {
                "writing"
            }
        } else if parts.is_empty() {
            "Wrote"
        } else {
            "wrote"
        };
        let count = counts.team_memory_write_count;
        let noun = if count == 1 { "memory" } else { "memories" };
        parts.push(format!("{verb} {count} team {noun}"));
    }
}
