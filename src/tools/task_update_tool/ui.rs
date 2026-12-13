//! UI-only renderer contract for official `TaskUpdateTool`.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskUpdateResultView {
    pub success: bool,
    pub task_id: String,
    pub updated_fields: Vec<String>,
    pub error: Option<String>,
    pub status_to: Option<String>,
    pub teammate_completion_nudge: bool,
    pub verification_nudge_needed: bool,
}

pub fn user_facing_name() -> &'static str {
    "TaskUpdate"
}

pub fn render_tool_use_message() -> Option<&'static str> {
    None
}

pub fn renders_success_result() -> bool {
    false
}

pub fn map_tool_result_content(result: &TaskUpdateResultView) -> String {
    if !result.success {
        return result
            .error
            .clone()
            .unwrap_or_else(|| format!("Task #{} not found", result.task_id));
    }

    let mut content = format!(
        "Updated task #{} {}",
        result.task_id,
        result.updated_fields.join(", ")
    );
    if result.status_to.as_deref() == Some("completed") && result.teammate_completion_nudge {
        content.push_str("\n\nTask completed. Call TaskList now to find your next available task or see if your work unblocked others.");
    }
    if result.verification_nudge_needed {
        // Maps to: CC `TaskUpdateTool.ts:396-398` — VERIFICATION_AGENT_TYPE
        // interpolates as "verification" (AgentTool/constants).
        content.push_str(&format!(
            "\n\nNOTE: You just closed out 3+ tasks and none of them was a verification step. Before writing your final summary, spawn the verification agent (subagent_type=\"{}\"). You cannot self-assign PARTIAL by listing caveats in your summary — only the verifier issues a verdict.",
            crate::tools::agent_tool::constants::VERIFICATION_AGENT_TYPE
        ));
    }
    content
}
