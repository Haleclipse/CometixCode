//! Maps to: CC `components/tasks/renderToolActivity.tsx:1-39`.

use crate::types::tools::{Tool, find_tool_by_name};

#[derive(Clone, Debug, PartialEq)]
pub struct ToolActivity {
    pub tool_name: String,
    pub input: serde_json::Value,
}

/// Typed UI callback projection for the behavioral fields (`userFacingName`,
/// `renderToolUseMessage`) that are not part of Rust's API schema metadata.
pub fn render_tool_activity(
    activity: &ToolActivity,
    tools: &[Tool],
    user_facing: impl Fn(&Tool, &serde_json::Value) -> Result<(Option<String>, Option<String>), String>,
) -> String {
    let Some(tool) = find_tool_by_name(tools, &activity.tool_name) else {
        return activity.tool_name.clone();
    };
    match user_facing(tool, &activity.input) {
        Ok((Some(name), Some(arguments))) if !arguments.is_empty() => {
            format!("{name}({arguments})")
        }
        Ok((Some(name), _)) if !name.is_empty() => name,
        _ => activity.tool_name.clone(),
    }
}
