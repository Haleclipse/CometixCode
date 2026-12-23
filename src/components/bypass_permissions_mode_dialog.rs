//! Maps to: CC `components/BypassPermissionsModeDialog.tsx`.
//!
//! Accepting is written to the user settings by the dialog, so it is asked
//! once; declining it or cancelling ends the process, as CC's
//! `gracefulShutdownSync` calls do.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::services::analytics::log_event;
use crate::utils::graceful_shutdown::graceful_shutdown;
use crate::utils::settings::{SettingSource, update_settings_for_source};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::json;

/// Maps to: CC `BypassPermissionsModeDialog.tsx:65-68` `Select` options.
fn bypass_permissions_mode_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "No, exit".to_string(),
            value: "decline".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Yes, I accept".to_string(),
            value: "accept".to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC `BypassPermissionsModeDialog.tsx:9-11` `Props`.
#[derive(Default, Props)]
pub struct BypassPermissionsModeDialogProps<'a> {
    pub on_accept: HandlerMut<'a, ()>,
}

/// Maps to: CC `BypassPermissionsModeDialog.tsx:13-73`.
#[component]
pub fn BypassPermissionsModeDialog<'a>(
    props: &mut BypassPermissionsModeDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // `:16-18`.
    hooks.use_effect(
        || {
            log_event("tengu_bypass_permissions_mode_dialog_shown", json!({}));
        },
        (),
    );
    // The value chosen, handed from the Select's handler to this body, which
    // holds `onAccept`.
    let mut chosen = hooks.use_state(|| Option::<String>::None);
    // `:20-36` `onChange`.
    let value = chosen.read().clone();
    if let Some(value) = value {
        chosen.set(None);
        match value.as_str() {
            "accept" => {
                log_event("tengu_bypass_permissions_mode_dialog_accept", json!({}));
                if let Err(error) = update_settings_for_source(
                    SettingSource::User,
                    &serde_json::Map::from_iter([(
                        "skipDangerousModePermissionPrompt".to_string(),
                        json!(true),
                    )]),
                ) {
                    crate::utils::log::log_error(crate::utils::log::LogError::new(
                        error.to_string(),
                    ));
                }
                (props.on_accept)(());
            }
            _ => graceful_shutdown(1, "other"),
        }
    }

    // `:42-72`; `:38-40` `handleEscape`.
    element! {
        Dialog(
            title: "WARNING: Claude Code running in Bypass Permissions mode".to_string(),
            color: Some(theme.error),
            on_cancel: move |_| graceful_shutdown(0, "other"),
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(
                    content: "In Bypass Permissions mode, Claude Code will not ask for your approval before running potentially dangerous commands.\nThis mode should only be used in a sandboxed container/VM that has restricted internet access and can easily be restored if damaged.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Text(
                    content: "By proceeding, you accept all responsibility for actions taken while running in Bypass Permissions mode.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Link(url: "https://code.claude.com/docs/en/security".to_string())
            }
            BypassPermissionsModeDialogSelect(
                on_change: move |value: String| chosen.set(Some(value)),
            )
        }
    }
}

#[derive(Default, Props)]
struct BypassPermissionsModeDialogSelectProps<'a> {
    on_change: HandlerMut<'a, String>,
}

/// Maps to: CC `BypassPermissionsModeDialog.tsx:64-70`, the `<Select>` inside
/// the Dialog: the default viewport, indexes and layout. It has no
/// `onCancel`, so Escape is the Dialog's. L1 (inline Select state carrier,
/// PORTING.md): its hooks live in a child of the Dialog, so it sees a key
/// before the Dialog does, as CC's child-first listeners do.
#[component]
fn BypassPermissionsModeDialogSelect<'a>(
    props: &mut BypassPermissionsModeDialogSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = bypass_permissions_mode_options();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
    }
}
