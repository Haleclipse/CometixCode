//! Maps to: CC `components/mcp/McpParsingWarnings.tsx`.
//!
//! Renders read-only diagnostics from `services/mcp/config.ts#getMcpConfigsByScope`.
//! This component does not mutate config, approve MCP servers, or start clients.

use crate::services::mcp::config::{
    McpConfigErrorSeverity, McpConfigValidationError, get_mcp_configs_by_scope,
};
use crate::services::mcp::types::ConfigScope;
use crate::services::mcp::utils::{describe_mcp_config_file_path, get_scope_label};
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigDiagnosticSection {
    pub scope: ConfigScope,
    pub parsing_errors: Vec<McpConfigValidationError>,
    pub warnings: Vec<McpConfigValidationError>,
}

/// Maps to: CC `McpParsingWarnings.tsx#filterErrors`.
pub fn filter_mcp_config_errors(
    errors: &[McpConfigValidationError],
    severity: McpConfigErrorSeverity,
) -> Vec<McpConfigValidationError> {
    errors
        .iter()
        .filter(|error| error.mcp_error_metadata.severity == severity)
        .cloned()
        .collect()
}

/// Maps to: CC `McpParsingWarnings.tsx` `scopes = useMemo(...)`.
pub fn mcp_config_diagnostic_sections() -> Vec<McpConfigDiagnosticSection> {
    [
        ConfigScope::User,
        ConfigScope::Project,
        ConfigScope::Local,
        ConfigScope::Enterprise,
    ]
    .into_iter()
    .map(|scope| {
        let config = get_mcp_configs_by_scope(scope);
        McpConfigDiagnosticSection {
            scope,
            parsing_errors: filter_mcp_config_errors(&config.errors, McpConfigErrorSeverity::Fatal),
            warnings: filter_mcp_config_errors(&config.errors, McpConfigErrorSeverity::Warning),
        }
    })
    .collect()
}

fn format_error_detail(error: &McpConfigValidationError) -> String {
    let server_name = error
        .mcp_error_metadata
        .server_name
        .as_deref()
        .map(|name| format!("[{name}] "))
        .unwrap_or_default();
    let path = if error.path.is_empty() {
        String::new()
    } else {
        format!("{}: ", error.path)
    };
    format!("{server_name}{path}{}", error.message)
}

fn render_section(
    section: McpConfigDiagnosticSection,
    theme: crate::utils::theme::Theme,
) -> Option<AnyElement<'static>> {
    let has_errors = !section.parsing_errors.is_empty();
    let has_warnings = !section.warnings.is_empty();
    if !has_errors && !has_warnings {
        return None;
    }
    let heading = if has_errors {
        "[Failed to parse] "
    } else {
        "[Contains warnings] "
    };
    let heading_color = if has_errors {
        theme.error
    } else {
        theme.warning
    };
    let scope = section.scope;
    let inactive = |text: String| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(theme.inactive);
        segment
    };
    let tinted = |text: &str, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    // CC `:28-40`: the heading and location rows hold two default-`wrap`
    // Texts each. Only the second one shrinks (PORTING `Ink row box holding
    // wrapping text`); the leading label keeps its width.
    Some(
        element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                View(flex_direction: FlexDirection::Row) {
                    View(flex_shrink: 0.0f32) {
                        Text(content: heading.to_string(), color: heading_color)
                    }
                    Text(content: get_scope_label(scope).to_string(), wrap: TextWrap::Wrap)
                }
                View(flex_direction: FlexDirection::Row) {
                    View(flex_shrink: 0.0f32) {
                        Text(content: "Location: ".to_string(), color: theme.inactive)
                    }
                    Text(content: describe_mcp_config_file_path(scope), color: theme.inactive, wrap: TextWrap::Wrap)
                }
                // CC `:41-79`: each diagnostic row is one `<Text>` flow with
                // the `└ `, the tag and the dimmed detail nested inside it, so
                // a long detail folds back to the row's start.
                View(flex_direction: FlexDirection::Column, margin_left: 1u32) {
                    #(section.parsing_errors.into_iter().map(|error| {
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(
                                    segments: Some(vec![
                                        inactive("└ ".to_string()),
                                        tinted("[Error]", theme.error),
                                        inactive(format!(" {}", format_error_detail(&error))),
                                    ]),
                                    wrap: TextWrap::Wrap,
                                )
                            }
                        }
                    }))
                    #(section.warnings.into_iter().map(|warning| {
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(
                                    segments: Some(vec![
                                        inactive("└ ".to_string()),
                                        tinted("[Warning]", theme.warning),
                                        inactive(format!(" {}", format_error_detail(&warning))),
                                    ]),
                                    wrap: TextWrap::Wrap,
                                )
                            }
                        }
                    }))
                }
            }
        }
        .into_any(),
    )
}

#[component]
pub fn McpParsingWarnings(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let sections = hooks.use_memo(mcp_config_diagnostic_sections, ());
    let has_diagnostics = sections
        .iter()
        .any(|section| !section.parsing_errors.is_empty() || !section.warnings.is_empty());
    if !has_diagnostics {
        return element! { View {} }.into_any();
    }

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            Text(content: "MCP Config Diagnostics".to_string(), weight: Weight::Bold, wrap: TextWrap::Wrap)
            // CC `:115-122`: the Link inside `<Text dimColor>` takes its
            // `inactive` foreground.
            View(margin_top: 1u32, flex_direction: FlexDirection::Row) {
                Text(
                    segments: Some({
                        let mut text = StyledSegment::new("For help configuring MCP servers, see: ");
                        text.styles.color = Some(theme.inactive);
                        let mut link = link_segment(
                            "https://code.claude.com/docs/en/mcp".to_string(),
                            None,
                            None,
                            None,
                        );
                        link.styles.color = Some(theme.inactive);
                        vec![text, link]
                    }),
                    wrap: TextWrap::Wrap,
                )
            }
            #(sections.into_iter().filter_map(|section| render_section(section, theme)))
        }
    }.into_any()
}
