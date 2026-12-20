//! Maps to: CC `utils/computerUse/toolRendering.tsx`: the rendering members
//! `getComputerUseMCPToolOverrides` (`computerUse/wrapper.tsx:305`) spreads
//! over a stdio Computer Use server's MCP tools under `feature('CHICAGO_MCP')`
//! (`services/mcp/client.ts:1983-1987`). Reached through
//! [`crate::types::tools::McpRenderingOverrides::ComputerUse`]; the server and
//! its `call` override are not set up by the port yet (`main.tsx:2441-2448`),
//! nor the in-process transport `client.ts:925-940` swaps in for that name.

use crate::components::message_response::MessageResponse;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use serde_json::Value;

/// `${value}` — a template literal's `String(value)`, `undefined` for an
/// absent value.
fn template(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), crate::utils::zod::js_string)
}

/// `value[index]` — an array element, a string's UTF-16 code unit or an
/// object's `"<index>"` property; anything else reads `undefined`.
fn index(value: &Value, index: usize) -> Option<Value> {
    match value {
        Value::Array(values) => values.get(index).cloned(),
        Value::Object(map) => map.get(&index.to_string()).cloned(),
        Value::String(text) => text
            .encode_utf16()
            .nth(index)
            .map(|unit| Value::String(String::from_utf16_lossy(&[unit]))),
        _ => None,
    }
}

/// Maps to: CC `toolRendering.tsx:18-20` `fmtCoord`.
fn fmt_coord(c: Option<&Value>) -> String {
    match c.filter(|c| crate::utils::zod::js_to_boolean(c)) {
        Some(c) => format!(
            "({}, {})",
            template(index(c, 0).as_ref()),
            template(index(c, 1).as_ref())
        ),
        None => String::new(),
    }
}

/// Maps to: CC `toolRendering.tsx:22-37` `RESULT_SUMMARY`.
fn result_summary(tool_name: &str) -> Option<&'static str> {
    Some(match tool_name {
        "screenshot" | "zoom" => "Captured",
        "request_access" => "Access updated",
        "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click" => {
            "Clicked"
        }
        "type" => "Typed",
        "key" | "hold_key" => "Pressed",
        "scroll" => "Scrolled",
        "left_click_drag" => "Dragged",
        "open_application" => "Opened",
        _ => return None,
    })
}

/// Maps to: CC `toolRendering.tsx:56-58` `userFacingName`.
pub fn user_facing_name(tool_name: &str) -> String {
    format!("Computer Use[{tool_name}]")
}

/// Maps to: CC `toolRendering.tsx:60-143` `renderToolUseMessage`.
/// AssistantToolUseMessage.tsx contract: null hides the ENTIRE row, '' shows
/// the tool name without "(args)". Every path below returns '' when there's
/// nothing to show — never null.
pub fn render_tool_use_message(input: &Value, tool_name: &str) -> String {
    let field = |key: &str| input.get(key);
    let string_field = |key: &str| input.get(key).and_then(Value::as_str);
    match tool_name {
        "screenshot"
        | "left_mouse_down"
        | "left_mouse_up"
        | "cursor_position"
        | "list_granted_applications"
        | "read_clipboard" => String::new(),

        "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click"
        | "mouse_move" => fmt_coord(field("coordinate")),

        "left_click_drag" => {
            if field("start_coordinate").is_some_and(crate::utils::zod::js_to_boolean) {
                format!(
                    "{} → {}",
                    fmt_coord(field("start_coordinate")),
                    fmt_coord(field("coordinate"))
                )
            } else {
                format!("to {}", fmt_coord(field("coordinate")))
            }
        }

        "type" => string_field("text")
            .map(|text| format!("\"{}\"", truncate_to_width(text, 40)))
            .unwrap_or_default(),

        "key" | "hold_key" => string_field("text").unwrap_or_default().to_string(),

        "scroll" => {
            // `[input.direction, input.amount && `×${input.amount}`,
            // input.coordinate && `at ${fmtCoord(input.coordinate)}`]
            // .filter(Boolean).join(' ')`.
            fn truthy(value: Option<&Value>) -> Option<&Value> {
                value.filter(|v| crate::utils::zod::js_to_boolean(v))
            }
            [
                truthy(field("direction")).map(crate::utils::zod::js_string),
                truthy(field("amount"))
                    .map(|amount| format!("×{}", crate::utils::zod::js_string(amount))),
                truthy(field("coordinate"))
                    .map(|coordinate| format!("at {}", fmt_coord(Some(coordinate)))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
        }

        "zoom" => match field("region") {
            Some(Value::Array(r)) if r.len() == 4 => format!(
                "[{}, {}, {}, {}]",
                template(r.first()),
                template(r.get(1)),
                template(r.get(2)),
                template(r.get(3))
            ),
            _ => String::new(),
        },

        "wait" => field("duration")
            .and_then(Value::as_f64)
            .map(|duration| {
                format!(
                    "{}s",
                    crate::utils::zod::javascript_number_to_string(duration)
                )
            })
            .unwrap_or_default(),

        "write_clipboard" => string_field("text")
            .map(|text| format!("\"{}\"", truncate_to_width(text, 40)))
            .unwrap_or_default(),

        "open_application" => string_field("bundle_id").unwrap_or_default().to_string(),

        "request_access" => match field("apps") {
            Some(Value::Array(apps)) => apps
                .iter()
                .map(|app| {
                    app.get("displayName")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                })
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::new(),
        },

        "computer_batch" => match field("actions") {
            Some(Value::Array(actions)) => format!("{} actions", actions.len()),
            _ => String::new(),
        },

        _ => String::new(),
    }
}

/// Maps to: CC `toolRendering.tsx:145-155` `renderToolResultMessage`:
/// "Non-verbose: one-line dim summary, like Chrome's pattern." Only a
/// content-block array draws anything: a string is not an object, and any
/// other value fails the success row's schema check first. In CC 2.1.88 the
/// array fails that check too (`z.string()`, `UserToolSuccessMessage.tsx:80`),
/// so this renderer only runs under the success row's declared MCP deviation
/// (`user_tool_result_message/mod.rs`, "Cometix-specific deviation").
pub fn render_tool_result_message(
    output: &Value,
    tool_name: &str,
    verbose: bool,
    theme: &Theme,
) -> Option<AnyElement<'static>> {
    if verbose || !output.is_array() {
        return None;
    }

    let summary = result_summary(tool_name)?;
    Some(
        element! {
            MessageResponse(height: Some(1u32)) {
                Text(content: summary, color: theme.inactive)
            }
        }
        .into_any(),
    )
}
