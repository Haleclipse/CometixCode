//! UI-only renderer contract for official `TeamCreateTool/UI.tsx`.

pub fn user_facing_name() -> &'static str {
    ""
}

pub fn render_tool_use_message(team_name: Option<&str>) -> String {
    format!("create team: {}", team_name.unwrap_or_default())
}

pub fn renders_success_result() -> bool {
    false
}
