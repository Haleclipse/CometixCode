//! Main-screen-safe subset of official `EnterPlanModeTool/UI.tsx`.

use super::Output;
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderTone,
};
use crate::constants::figures::BLACK_CIRCLE;

/// The Rust stand-in for CC's `outputSchema.safeParse(toolUseResult)`
/// (`UserToolSuccessMessage.tsx:80`): `message` is the only field, required
/// (`EnterPlanModeTool.ts:28-32`).
pub(crate) fn parse_output(value: &serde_json::Value) -> Option<Output> {
    let map = value.as_object()?;
    Some(Output {
        message: map.get("message")?.as_str()?.to_string(),
    })
}

/// Serializes [`Output`] to CC's exact `toolUseResult` wire shape.
pub(crate) fn output_to_value(output: &Output) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "message".to_string(),
        serde_json::Value::String(output.message.clone()),
    );
    serde_json::Value::Object(map)
}

/// Maps to: CC `EnterPlanModeTool/UI.tsx:14-32` `renderToolResultMessage` —
/// the constant two-line acknowledgement; the parsed output itself is unused,
/// but the safeParse gate still runs first.
pub(crate) fn render_tool_result_message(
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolRenderLine> {
    if raw_output.and_then(parse_output).is_none() {
        return Vec::new();
    }
    vec![
        ToolRenderLine::new(
            format!("{BLACK_CIRCLE} Entered plan mode"),
            ToolRenderTone::Normal,
        ),
        ToolRenderLine::new(
            "Claude is now exploring and designing an implementation approach.",
            ToolRenderTone::Inactive,
        ),
    ]
}

/// The element [`render_tool_result_message`] projects into lines, for the
/// message row: CC returns its own `Box` (`:20-31`), not a `MessageResponse`,
/// so there is no `⎿` — a top margin, the `plan` mode dot, and the
/// explanation indented by two. The caller has already run the safeParse gate.
pub(crate) fn render_tool_result_message_element(
    theme: &crate::utils::theme::Theme,
) -> iocraft::prelude::AnyElement<'static> {
    use iocraft::prelude::*;
    let plan_color = crate::utils::theme::mode_color(
        theme,
        crate::utils::permissions::permission_mode::get_mode_color(
            crate::types::permissions::PermissionMode::Plan,
        ),
    );
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                Text(content: BLACK_CIRCLE, color: plan_color)
                Text(content: " Entered plan mode")
            }
            View(padding_left: 2u32) {
                Text(
                    content: "Claude is now exploring and designing an implementation approach.",
                    color: theme.inactive,
                )
            }
        }
    }
    .into_any()
}

/// Maps to: CC `:34-41` `renderToolUseRejectedMessage`: a top margin and the
/// dot in `getModeColor('default')`, the `text` key.
pub(crate) fn render_tool_use_rejected_message_element(
    theme: &crate::utils::theme::Theme,
) -> iocraft::prelude::AnyElement<'static> {
    use iocraft::prelude::*;
    let default_color = crate::utils::theme::mode_color(
        theme,
        crate::utils::permissions::permission_mode::get_mode_color(
            crate::types::permissions::PermissionMode::Default,
        ),
    );
    element! {
        View(flex_direction: FlexDirection::Row, margin_top: 1u32) {
            Text(content: BLACK_CIRCLE, color: default_color)
            Text(content: " User declined to enter plan mode")
        }
    }
    .into_any()
}
