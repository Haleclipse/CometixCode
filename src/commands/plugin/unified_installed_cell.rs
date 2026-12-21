//! Maps to: CC commands/plugin/UnifiedInstalledCell.tsx.
use super::unified_types::{UnifiedInstalledItem, UnifiedInstalledKind};
use crate::services::mcp::types::McpServerConnectionType;
use iocraft::prelude::*;
#[derive(Default, Props)]
pub struct UnifiedInstalledCellProps {
    pub item: Option<UnifiedInstalledItem>,
    pub is_selected: bool,
}
/// Maps to: CC UnifiedInstalledCell.tsx:14-151#UnifiedInstalledCell.
#[component]
pub fn UnifiedInstalledCell(
    props: &UnifiedInstalledCellProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let Some(item) = &props.item else {
        return element! {View}.into_any();
    };
    let selected = props.is_selected;
    let figures = crate::constants::figures::figures();
    let (icon, status, status_color, tag, indented) = match &item.kind {
        UnifiedInstalledKind::Plugin {
            is_enabled,
            errors,
            pending_toggle,
            ..
        } => {
            let (icon, text, color) = if let Some(pending) = pending_toggle {
                (
                    figures.arrow_right,
                    if pending == "will-enable" {
                        "will enable".into()
                    } else {
                        "will disable".into()
                    },
                    theme.suggestion,
                )
            } else if !errors.is_empty() {
                (
                    figures.cross,
                    format!(
                        "{} {}",
                        errors.len(),
                        if errors.len() == 1 { "error" } else { "errors" }
                    ),
                    theme.error,
                )
            } else if !is_enabled {
                (figures.radio_off, "disabled".into(), theme.inactive)
            } else {
                (figures.tick, "enabled".into(), theme.success)
            };
            (icon, text, color, "Plugin", false)
        }
        UnifiedInstalledKind::FailedPlugin { errors } => (
            figures.cross,
            format!(
                "failed to load · {} {}",
                errors.len(),
                if errors.len() == 1 { "error" } else { "errors" }
            ),
            theme.error,
            "Plugin",
            false,
        ),
        UnifiedInstalledKind::FlaggedPlugin { .. } => (
            figures.warning,
            "removed".into(),
            theme.warning,
            "Plugin",
            false,
        ),
        UnifiedInstalledKind::Mcp { client, indented } => {
            let (icon, text, color) = match client.official_client_type() {
                McpServerConnectionType::Connected => (figures.tick, "connected", theme.success),
                McpServerConnectionType::Disabled => {
                    (figures.radio_off, "disabled", theme.inactive)
                }
                McpServerConnectionType::Pending => {
                    (figures.radio_off, "connecting…", theme.inactive)
                }
                McpServerConnectionType::NeedsAuth => {
                    (figures.triangle_up_outline, "Enter to auth", theme.warning)
                }
                _ => (figures.cross, "failed", theme.error),
            };
            (icon, text.into(), color, "MCP", *indented)
        }
    };
    // CC `:45-51`, `:65-71`, `:86-92`, `:125-132`, `:143-148`: every `dimColor`
    // here is ThemedText's `inactive` foreground. `<Text dimColor={!isSelected}>
    // {' '}<Text backgroundColor="userMessageBackground">…</Text></Text>` is one
    // text whose label keeps its background and takes the parent's foreground.
    // The status icon is a pre-colored `color(…, theme)(figure)` string inside
    // `<Text dimColor={!isSelected}> · {statusIcon} </Text>`, so it keeps its
    // status color while the text around it is `inactive`.
    let dim_color = (!selected).then_some(theme.inactive);
    let mut label = StyledSegment::new(tag);
    label.styles.background_color = Some(theme.user_message_bg);
    let label_segments = vec![StyledSegment::new(" "), label];
    let mut icon_segment = StyledSegment::new(icon);
    icon_segment.styles.color = Some(status_color);
    let status_segments = vec![
        StyledSegment::new(" · "),
        icon_segment,
        StyledSegment::new(" "),
    ];
    element!{View(flex_direction:FlexDirection::Row){Text(content:if selected{format!("{} ",figures.pointer)}else{"  ".into()},color:selected.then_some(theme.suggestion)) #(indented.then(||element!{Text(content:"└ ",color:dim_color)})) Text(content:item.name.clone(),color:selected.then_some(theme.suggestion)) Text(segments:Some(label_segments),color:dim_color) #(item.marketplace.as_ref().map(|m|element!{Text(content:format!(" · {m}"),color:theme.inactive)})) Text(segments:Some(status_segments),color:dim_color) Text(content:status,color:dim_color)}}.into_any()
}
