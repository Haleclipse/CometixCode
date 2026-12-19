//! Maps to: CC components/Settings/Status.tsx
//! Status tab — shows session info, model, version, account diagnostics.

use crate::components::design_system::keyboard_shortcut_hint::keyboard_shortcut_hint_segments;
use crate::constants::product;
use crate::services::mcp::types::McpServerConnection;
use crate::utils::status as status_utils;
use crate::utils::status::{
    Property, build_account_properties, build_api_provider_properties, build_ide_properties,
    build_installation_diagnostics, build_installation_health_diagnostics, build_mcp_properties,
    build_memory_diagnostics, build_sandbox_properties, build_setting_sources_properties,
    get_model_display_label,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct StatusProps {
    /// CC `diagnosticsPromise` (`Status.tsx:30`), which Settings starts once
    /// when the pane opens: `None` while it is pending, the `<Suspense
    /// fallback={null}>` around `<Diagnostics>` (`:154-156`) drawing nothing.
    pub diagnostics: Option<Vec<String>>,
}

/// Maps to: CC `components/Settings/Status.tsx:33-46` `buildPrimarySection`.
fn build_primary_section(theme: &Theme) -> Vec<Property> {
    let session_id = crate::bootstrap::state::get_session_id();
    let custom_title = crate::utils::session_storage::get_current_session_title(&session_id);
    // CC `:36` `customTitle ?? <Text dimColor>/rename to add a name</Text>`.
    let name_value = match custom_title {
        Some(title) => status_utils::PropertyValue::String(title),
        None => {
            let mut placeholder = StyledSegment::new("/rename to add a name");
            placeholder.styles.color = Some(theme.inactive);
            status_utils::PropertyValue::Node(vec![placeholder])
        }
    };
    let string = |label: &'static str, value: String| Property {
        label: Some(label),
        value: status_utils::PropertyValue::String(value),
    };

    let mut properties = vec![
        string("Version", product::VERSION.to_string()),
        Property {
            label: Some("Session name"),
            value: name_value,
        },
        string("Session ID", session_id),
        string("cwd", crate::utils::cwd::get_cwd().display().to_string()),
    ];
    properties.extend(build_account_properties());
    properties.extend(build_api_provider_properties());
    properties
}

/// Maps to: CC `components/Settings/Status.tsx:48-72` `buildSecondarySection`.
fn build_secondary_section(
    main_loop_model: Option<&str>,
    mcp_clients: &[McpServerConnection],
    theme: &Theme,
) -> Vec<Property> {
    let mut properties = vec![Property {
        label: Some("Model"),
        value: status_utils::PropertyValue::String(get_model_display_label(main_loop_model)),
    }];
    // CC `buildIDEProperties(mcp.clients, context.options.ideInstallationStatus,
    // theme)` (`:63-67`). The command context carries the REPL's
    // `ideInstallationStatus` state (`REPL.tsx:1116`, `:3202`), which only
    // `useIDEIntegration` sets (`:2337-2343`); that hook is not ported
    // (`docs/MODULE_MAP.tsv` row `hooks/useIDEIntegration.tsx`), so the state
    // keeps its initial `null`.
    properties.extend(build_ide_properties(mcp_clients, None, theme));
    properties.extend(build_mcp_properties(mcp_clients, theme));
    properties.extend(build_sandbox_properties());
    properties.extend(build_setting_sources_properties());
    properties
}

/// Maps to: CC `components/Settings/Status.tsx:74-80` `buildDiagnostics`.
pub fn build_diagnostics() -> Vec<String> {
    let mut diagnostics = build_installation_diagnostics();
    diagnostics.extend(build_installation_health_diagnostics());
    diagnostics.extend(build_memory_diagnostics());
    diagnostics
}

#[derive(Default, Props)]
struct PropertyValueProps {
    value: Option<status_utils::PropertyValue>,
}

/// Maps to: CC `components/Settings/Status.tsx:82-107` `PropertyValue`.
#[component]
fn PropertyValue(props: &PropertyValueProps) -> impl Into<AnyElement<'static>> {
    match props.value.clone() {
        Some(status_utils::PropertyValue::Array(items)) => {
            let last = items.len().saturating_sub(1);
            element! {
                View(flex_wrap: FlexWrap::Wrap, column_gap: 1u32, flex_shrink: 99.0f32) {
                    #(items.into_iter().enumerate().map(|(index, item)| element! {
                        Text(content: format!("{item}{}", if index < last { "," } else { "" }))
                    }))
                }
            }
            .into_any()
        }
        // CC `:102-104` `<Text>{value}</Text>`. Ink's Text writes a string's
        // Chalk SGR verbatim; iocraft's Text does not parse it, so `Ansi` is
        // the transport.
        Some(status_utils::PropertyValue::String(value)) => {
            element! { Ansi(content: value, wrap: TextWrap::Wrap) }.into_any()
        }
        Some(status_utils::PropertyValue::Node(segments)) => {
            element! { Text(segments: Some(segments)) }.into_any()
        }
        None => element! { View() {} }.into_any(),
    }
}

/// Maps to: CC `components/Settings/Status.tsx:109-168` `Status`.
#[component]
pub fn Status(props: &StatusProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:113-115`.
    let main_loop_model =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.main_loop_model.clone());
    let mcp = crate::state::app_state::use_app_state(&mut hooks, |state| {
        std::sync::Arc::clone(&state.mcp)
    });
    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    // CC `:121-127` `useMemo(…, [mainLoopModel, mcp, theme, context])`: `mcp`
    // by reference (PORTING.md `useMemo(_, [objRef])`). `context` is the
    // command context, fixed for one pane, so it adds no dep here.
    let sections = hooks.use_memo(
        || {
            [
                build_primary_section(&theme),
                build_secondary_section(main_loop_model.as_deref(), &mcp.clients, &theme),
            ]
        },
        (
            main_loop_model.clone(),
            std::sync::Arc::as_ptr(&mcp) as usize,
            theme_name as u8,
        ),
    );
    // CC `:135`: `flexGrow` 1 inside a Modal (fullscreen only), else unset.
    let grow = if crate::context::modal_context::use_is_inside_modal(&hooks) {
        1.0f32
    } else {
        0.0f32
    };
    let diagnostics = props.diagnostics.clone().unwrap_or_default();
    // CC `:158-165`: `<Text dimColor><ConfigurableShortcutHint action="confirm:no"
    // context="Settings" fallback="Esc" description="cancel" /></Text>`, one
    // flow in ThemedText's inactive foreground (`ThemedText.tsx:108-113`).
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        "Esc",
    );
    let footer = keyboard_shortcut_hint_segments(&cancel_shortcut, "cancel", false, false);

    // CC `:137-166`: an unpadded column; the sections and diagnostics sit in
    // an inner `gap={1}` column, the footer directly below it.
    element! {
        View(flex_direction: FlexDirection::Column, flex_grow: grow) {
            View(flex_direction: FlexDirection::Column, gap: 1u32, flex_grow: grow) {
                // CC `:140-152`: an empty section draws nothing.
                #(sections.into_iter().filter(|properties| !properties.is_empty()).map(|properties| element! {
                    View(flex_direction: FlexDirection::Column) {
                        #(properties.into_iter().map(|Property { label, value }| element! {
                            // CC `:145-148`. Only the value wraps in the row
                            // (PORTING.md `Ink row box holding wrapping text`).
                            View(flex_direction: FlexDirection::Row, gap: 1u32, flex_shrink: 0.0f32) {
                                #(label.map(|label| element! {
                                    View(flex_shrink: 0.0f32) {
                                        Text(content: format!("{label}:"), weight: Weight::Bold)
                                    }
                                }))
                                PropertyValue(value: Some(value))
                            }
                        }))
                    }
                }))
                // CC `:170-192` `Diagnostics`.
                #((!diagnostics.is_empty()).then(|| element! {
                    View(flex_direction: FlexDirection::Column, padding_bottom: 1u32) {
                        Text(content: "System Diagnostics", weight: Weight::Bold)
                        #(diagnostics.into_iter().map(|diagnostic| element! {
                            View(flex_direction: FlexDirection::Row, gap: 1u32, padding_left: 1u32, padding_right: 1u32) {
                                View(flex_shrink: 0.0f32) {
                                    Text(content: crate::constants::figures::get().warning, color: theme.error)
                                }
                                Text(content: diagnostic, wrap: TextWrap::Wrap)
                            }
                        }))
                    }
                }))
            }
            Text(segments: Some(footer), color: theme.inactive)
        }
    }
}
