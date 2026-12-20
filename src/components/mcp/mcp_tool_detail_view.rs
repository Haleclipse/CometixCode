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
    // CC `:25-29`.
    let tool_name = get_mcp_display_name(&tool.name, &server.name);
    let full_display_name = tool.user_facing_name.as_deref().unwrap_or(&tool_name);
    let display_name = extract_mcp_tool_display_name(full_display_name);
    // CC `:62-69` `titleContent`: the name, then the annotations in their
    // own colours (`[open-world]` is `dimColor`, ThemedText's inactive), one
    // flow in Dialog's bold `permission` title.
    let annotation = |text: &str, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    let mut title = vec![StyledSegment::new(display_name)];
    if tool.is_read_only {
        title.push(annotation(" [read-only]", theme.success));
    }
    if tool.is_destructive {
        title.push(annotation(" [destructive]", theme.error));
    }
    if tool.is_open_world {
        title.push(annotation(" [open-world]", theme.inactive));
    }
    let mut pending_back = hooks.use_state(|| false);
    if pending_back.get() {
        pending_back.set(false);
        (props.on_back)(());
    }

    element! {
        Dialog(
            title_segments: Some(title),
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
                    Text(content: tool_name, color: theme.inactive, wrap: TextWrap::NoWrap)
                }
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Full name: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                    Text(content: tool.name.clone(), color: theme.inactive, wrap: TextWrap::NoWrap)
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
                                            Some(element! { Text(content: " (required)".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) })
                                        } else { None })
                                        Text(content: ": ".to_string(), wrap: TextWrap::NoWrap)
                                        Text(content: param.type_name.clone(), color: theme.inactive, wrap: TextWrap::NoWrap)
                                        #(param.description.as_ref().map(|description| element! {
                                            Text(content: format!(" - {description}"), color: theme.inactive, wrap: TextWrap::Wrap)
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
