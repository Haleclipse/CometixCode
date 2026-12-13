//! Maps to: CC `components/mcp/MCPToolDetailView.tsx`.
//!
//! The description/schema are rendered from already-known metadata; no tool
//! description async call or MCP request is executed here.

use super::types::{McpToolInfo, ServerInfo};
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::dialog::Dialog;
use crate::services::mcp::mcp_string_utils::{extract_mcp_tool_display_name, get_mcp_display_name};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct MCPToolDetailViewProps<'a> {
    pub tool: Option<McpToolInfo>,
    pub server: Option<ServerInfo>,
    pub on_back: HandlerMut<'a, ()>,
}

pub fn tool_title_parts(tool: &McpToolInfo, server_name: &str) -> (String, Vec<&'static str>) {
    let tool_name = get_mcp_display_name(&tool.name, server_name);
    let full_display_name = tool.user_facing_name.as_deref().unwrap_or(&tool_name);
    let display_name = extract_mcp_tool_display_name(full_display_name);
    let mut annotations = Vec::new();
    if tool.is_read_only {
        annotations.push("[read-only]");
    }
    if tool.is_destructive {
        annotations.push("[destructive]");
    }
    if tool.is_open_world {
        annotations.push("[open-world]");
    }
    (display_name, annotations)
}

#[component]
pub fn MCPToolDetailView<'a>(
    props: &mut MCPToolDetailViewProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let Some(tool) = props.tool.clone() else {
        return element! { View {} }.into_any();
    };
    let Some(server) = props.server.clone() else {
        return element! { View {} }.into_any();
    };
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let (display_name, _) = tool_title_parts(&tool, &server.name);
    let tool_name = get_mcp_display_name(&tool.name, &server.name);
    let mut title_children = vec![element! {
        Text(content: display_name, color: theme.permission, weight: Weight::Bold, wrap: TextWrap::NoWrap)
    }
    .into_any()];
    if tool.is_read_only {
        title_children.push(element! {
            Text(content: " [read-only]".to_string(), color: theme.success, weight: Weight::Bold, wrap: TextWrap::NoWrap)
        }.into_any());
    }
    if tool.is_destructive {
        title_children.push(element! {
            Text(content: " [destructive]".to_string(), color: theme.error, weight: Weight::Bold, wrap: TextWrap::NoWrap)
        }.into_any());
    }
    if tool.is_open_world {
        title_children.push(element! {
            Text(content: " [open-world]".to_string(), color: theme.permission, weight: Weight::Bold, dim: true, wrap: TextWrap::NoWrap)
        }.into_any());
    }
    let mut pending_back = hooks.use_state(|| false);
    if pending_back.get() {
        pending_back.set(false);
        (props.on_back)(());
    }

    element! {
        Dialog(
            title: String::new(),
            title_children: title_children,
            subtitle: Some(server.name.clone()),
            input_guide_children: vec![element! {
                ConfigurableShortcutHint(
                    action: "confirm:no".to_string(),
                    context: "Confirmation".to_string(),
                    fallback: "Esc".to_string(),
                    description: "go back".to_string(),
                )
            }.into_any()],
            on_cancel: move |_| pending_back.set(true),
        ) {
            View(flex_direction: FlexDirection::Column) {
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Tool name: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                    Text(content: tool_name, dim: true, wrap: TextWrap::NoWrap)
                }
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Full name: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                    Text(content: tool.name.clone(), dim: true, wrap: TextWrap::NoWrap)
                }
                #(tool.description.as_ref().filter(|description| !description.is_empty()).map(|description| element! {
                    View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                        Text(content: "Description:".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: description.clone(), wrap: TextWrap::Wrap)
                    }
                }))
                #(if tool.parameters.is_empty() {
                    None
                } else {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                            Text(content: "Parameters:".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                            View(margin_left: 2u32, flex_direction: FlexDirection::Column) {
                                #(tool.parameters.iter().map(|param| element! {
                                    View(flex_direction: FlexDirection::Row) {
                                        Text(content: format!("• {}", param.name), wrap: TextWrap::NoWrap)
                                        #(if param.required {
                                            Some(element! { Text(content: " (required)".to_string(), dim: true, wrap: TextWrap::NoWrap) })
                                        } else { None })
                                        Text(content: ": ".to_string(), wrap: TextWrap::NoWrap)
                                        Text(content: param.type_name.clone(), dim: true, wrap: TextWrap::NoWrap)
                                        #(param.description.as_ref().map(|description| element! {
                                            Text(content: format!(" - {description}"), dim: true, wrap: TextWrap::Wrap)
                                        }))
                                    }
                                }))
                            }
                        }
                    })
                })
            }
        }
    }.into_any()
}
