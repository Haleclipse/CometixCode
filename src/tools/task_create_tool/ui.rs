//! UI-only renderer contract for official `TaskCreateTool`.

pub fn user_facing_name() -> &'static str {
    "TaskCreate"
}

pub fn render_tool_use_message() -> Option<&'static str> {
    None
}

pub fn renders_success_result() -> bool {
    false
}

pub fn map_tool_result_content(task_id: &str, subject: &str) -> String {
    format!("Task #{task_id} created successfully: {subject}")
}
