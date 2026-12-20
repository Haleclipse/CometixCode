//! Maps to: CC `utils/claudeInChrome/toolRendering.tsx`: the rendering members
//! `getClaudeInChromeMCPToolOverrides` spreads over a stdio Claude in Chrome
//! server's MCP tools (`services/mcp/client.ts:1977-1982`). Reached through
//! [`crate::types::tools::McpRenderingOverrides::ClaudeInChrome`]; the server
//! itself is not set up by the port yet (`main.tsx:2344-2389`), nor the
//! in-process transport `client.ts:905-924` swaps in for that name, so a
//! hand-written stdio config under the name runs its own command with these
//! overrides.

use crate::components::message_response::MessageResponse;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use serde_json::Value;

/// Maps to: CC `toolRendering.tsx:35`.
const CHROME_EXTENSION_FOCUS_TAB_URL_BASE: &str = "https://clau.de/chrome/tab/";

/// Maps to: CC `toolRendering.tsx:292-296` `userFacingName`:
/// "Trim the _mcp postfix that show up in some of the tool names".
pub fn user_facing_name(tool_name: &str) -> String {
    let display_name = tool_name.strip_suffix("_mcp").unwrap_or(tool_name);
    format!("Claude in Chrome[{display_name}]")
}

/// Maps to: CC `toolRendering.tsx:37-157` `renderChromeToolUseMessage`.
/// `None` is CC's `null`, which hides the whole row; `Some("")` its `''`,
/// the tool name without "(args)".
pub fn render_chrome_tool_use_message(
    input: &Value,
    tool_name: &str,
    verbose: bool,
) -> Option<String> {
    if let Some(tab_id) = input.get("tabId").and_then(Value::as_f64) {
        super::common::track_claude_in_chrome_tab_id(tab_id);
    }
    let string_field = |key: &str| input.get(key).and_then(Value::as_str);
    let number_field = |key: &str| input.get(key).and_then(Value::as_f64);
    let number = crate::utils::zod::javascript_number_to_string;

    // Build secondary info based on tool type and input
    let mut secondary_info: Vec<String> = Vec::new();

    match tool_name {
        "navigate" => {
            if let Some(url) = string_field("url") {
                match url::Url::parse(url) {
                    Ok(url) => secondary_info.push(url.host_str().unwrap_or_default().to_string()),
                    Err(_) => secondary_info.push(truncate_to_width(url, 30)),
                }
            }
        }

        "find" => {
            if let Some(query) = string_field("query") {
                secondary_info.push(format!("pattern: {}", truncate_to_width(query, 30)));
            }
        }

        "computer" => {
            if let Some(action) = string_field("action") {
                match action {
                    "left_click" | "right_click" | "double_click" | "middle_click" => {
                        if let Some(reference) = string_field("ref") {
                            secondary_info.push(format!("{action} on {reference}"));
                        } else if let Some(Value::Array(coordinate)) = input.get("coordinate") {
                            // `input.coordinate.join(', ')`: `null` elements
                            // join as the empty string.
                            let coordinate = coordinate
                                .iter()
                                .map(|value| match value {
                                    Value::Null => String::new(),
                                    value => crate::utils::zod::js_string(value),
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            secondary_info.push(format!("{action} at ({coordinate})"));
                        } else {
                            secondary_info.push(action.to_string());
                        }
                    }
                    "type" if string_field("text").is_some() => {
                        let text = string_field("text").unwrap_or_default();
                        secondary_info.push(format!("type \"{}\"", truncate_to_width(text, 15)));
                    }
                    "key" if string_field("text").is_some() => {
                        secondary_info
                            .push(format!("key {}", string_field("text").unwrap_or_default()));
                    }
                    "scroll" if string_field("scroll_direction").is_some() => {
                        secondary_info.push(format!(
                            "scroll {}",
                            string_field("scroll_direction").unwrap_or_default()
                        ));
                    }
                    "wait" if number_field("duration").is_some() => {
                        secondary_info.push(format!(
                            "wait {}s",
                            number(number_field("duration").unwrap_or_default())
                        ));
                    }
                    "left_click_drag" => secondary_info.push("drag".to_string()),
                    _ => secondary_info.push(action.to_string()),
                }
            }
        }

        "gif_creator" => {
            if let Some(action) = string_field("action") {
                secondary_info.push(action.to_string());
            }
        }

        "resize_window" => {
            if let (Some(width), Some(height)) = (number_field("width"), number_field("height")) {
                secondary_info.push(format!("{}x{}", number(width), number(height)));
            }
        }

        "read_console_messages" => {
            if let Some(pattern) = string_field("pattern") {
                secondary_info.push(format!("pattern: {}", truncate_to_width(pattern, 20)));
            }
            if input.get("onlyErrors") == Some(&Value::Bool(true)) {
                secondary_info.push("errors only".to_string());
            }
        }

        "read_network_requests" => {
            if let Some(url_pattern) = string_field("urlPattern") {
                secondary_info.push(format!("pattern: {}", truncate_to_width(url_pattern, 20)));
            }
        }

        "shortcuts_execute" => {
            if let Some(shortcut_id) = string_field("shortcutId") {
                secondary_info.push(format!("shortcut_id: {shortcut_id}"));
            }
        }

        "javascript_tool" => {
            // In verbose mode, show the full code
            if verbose && let Some(text) = string_field("text") {
                return Some(text.to_string());
            }
            // In non-verbose mode, return empty string to preserve View Tab layout
            return Some(String::new());
        }

        "tabs_create_mcp" | "tabs_context_mcp" | "form_input" | "shortcuts_list" | "read_page"
        | "upload_image" | "get_page_text" | "update_plan" => {
            // These tools don't have meaningful secondary info to show inline.
            // Return empty string (not null) to ensure tool header still renders.
            return Some(String::new());
        }

        _ => {}
    }

    let joined = secondary_info.join(", ");
    (!joined.is_empty()).then_some(joined)
}

/// Maps to: CC `toolRendering.tsx:159-192` `renderChromeViewTabLink`: a
/// clickable "View Tab" link, `None` without hyperlink support or a usable
/// `tabId`.
pub fn render_chrome_view_tab_link(input: &Value, theme: &Theme) -> Option<AnyElement<'static>> {
    if !iocraft::prelude::supports_hyperlinks() {
        return None;
    }
    let tab_id = match input.get("tabId")? {
        Value::Number(tab_id) => tab_id.as_f64().unwrap_or(f64::NAN),
        Value::String(tab_id) => crate::utils::string_utils::js_parse_int(tab_id, Some(10)),
        _ => f64::NAN,
    };
    if tab_id.is_nan() {
        return None;
    }
    let link_url = format!(
        "{CHROME_EXTENSION_FOCUS_TAB_URL_BASE}{}",
        crate::utils::zod::javascript_number_to_string(tab_id)
    );
    let mut link = link_segment(link_url, Some("[View Tab]".to_string()), None, Some(true));
    link.styles.color = Some(theme.subtle);
    Some(element! { Text(segments: Some(vec![StyledSegment::new(" "), link])) }.into_any())
}

/// Maps to: CC `toolRendering.tsx:199-266` `renderChromeToolResultMessage`'s
/// summaries.
fn chrome_tool_result_summary(tool_name: &str) -> Option<&'static str> {
    Some(match tool_name {
        "navigate" => "Navigation completed",
        "tabs_create_mcp" => "Tab created",
        "tabs_context_mcp" => "Tabs read",
        "form_input" => "Input completed",
        "computer" => "Action completed",
        "resize_window" => "Window resized",
        "find" => "Search completed",
        "gif_creator" => "GIF action completed",
        "read_console_messages" => "Console messages retrieved",
        "read_network_requests" => "Network requests retrieved",
        "shortcuts_list" => "Shortcuts retrieved",
        "shortcuts_execute" => "Shortcut executed",
        "javascript_tool" => "Script executed",
        "read_page" => "Page read",
        "upload_image" => "Image uploaded",
        "get_page_text" => "Page text retrieved",
        "update_plan" => "Plan updated",
        _ => return None,
    })
}

/// Maps to: CC `toolRendering.tsx:313-322` `renderToolResultMessage` and the
/// `renderChromeToolResultMessage` it calls (`:194-266`). Only a content-block
/// array draws anything: a string fails `isMCPToolResult` (`:326-330`) and any
/// other value the success row's schema check before it. In CC 2.1.88 the
/// array fails that check too (`z.string()`, `UserToolSuccessMessage.tsx:80`),
/// so this renderer only runs under the success row's declared MCP deviation
/// (`user_tool_result_message/mod.rs`, "Cometix-specific deviation").
pub fn render_tool_result_message(
    output: &Value,
    tool_name: &str,
    verbose: bool,
    theme: &Theme,
) -> Option<AnyElement<'static>> {
    if !output.is_array() {
        return None;
    }
    if verbose {
        return Some(
            crate::tools::mcp_tool::ui::render_tool_result_message_element(
                output, None, verbose, theme,
            ),
        );
    }

    let summary = chrome_tool_result_summary(tool_name)?;
    Some(
        element! {
            MessageResponse(height: Some(1u32)) {
                Text(content: summary, color: theme.inactive)
            }
        }
        .into_any(),
    )
}
