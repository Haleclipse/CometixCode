//! Maps to: CC `components/IdeAutoConnectDialog.tsx`.

use crate::components::custom_select::use_select_input::{
    SelectInputOptionMeta, UseSelectInputOptions, use_select_input,
};
use crate::components::custom_select::use_select_state::{UseSelectStateProps, use_select_state};
use crate::components::custom_select::{Select, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct IdeAutoConnectDialogProps<'a> {
    pub on_complete: HandlerMut<'a, ()>,
}

/// Maps to: CC `IdeAutoConnectDialog` (`:12-48`): the answer is saved, and
/// that it was asked; Esc completes without either.
#[component]
pub fn IdeAutoConnectDialog<'a>(
    props: &mut IdeAutoConnectDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // The value chosen and the cancel, handed from the Select's and the
    // Dialog's handlers to this body, which holds `onComplete`.
    let mut chosen = hooks.use_state(|| Option::<String>::None);
    let mut cancelled = hooks.use_state(|| false);
    let value = chosen.read().clone();
    if let Some(value) = value {
        chosen.set(None);
        let auto_connect = value == "yes";
        let _ = crate::utils::config::save_global_config(|current| {
            current.auto_connect_ide = Some(auto_connect);
            current.has_ide_auto_connect_dialog_been_shown = Some(true);
        });
        (props.on_complete)(());
    } else if cancelled.get() {
        cancelled.set(false);
        (props.on_complete)(());
    }

    element! {
        Dialog(
            title: "Do you wish to enable auto-connect to IDE?".to_string(),
            color: Some(theme.ide),
            on_cancel: move |_| cancelled.set(true),
        ) {
            YesNoSelect(
                values: vec!["yes", "no"],
                on_change: move |value: String| chosen.set(Some(value)),
            )
            Text(
                content: "You can also configure this in /config or with the --ide flag".to_string(),
                color: theme.inactive,
            )
        }
    }
}

/// Maps to: CC `shouldShowAutoConnectDialog` (`:50-57`).
pub fn should_show_auto_connect_dialog() -> bool {
    let config = crate::utils::config::load_global_config();
    !crate::utils::ide::is_supported_terminal()
        && config.auto_connect_ide != Some(true)
        && config.has_ide_auto_connect_dialog_been_shown != Some(true)
}

#[derive(Default, Props)]
pub struct IdeDisableAutoConnectDialogProps<'a> {
    /// CC `onComplete(disableAutoConnect)`.
    pub on_complete: HandlerMut<'a, bool>,
}

/// Maps to: CC `IdeDisableAutoConnectDialog` (`:63-101`): only a yes is saved.
#[component]
pub fn IdeDisableAutoConnectDialog<'a>(
    props: &mut IdeDisableAutoConnectDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut chosen = hooks.use_state(|| Option::<String>::None);
    let mut cancelled = hooks.use_state(|| false);
    let value = chosen.read().clone();
    if let Some(value) = value {
        chosen.set(None);
        let disable_auto_connect = value == "yes";
        if disable_auto_connect {
            let _ = crate::utils::config::save_global_config(|current| {
                current.auto_connect_ide = Some(false);
            });
        }
        (props.on_complete)(disable_auto_connect);
    } else if cancelled.get() {
        cancelled.set(false);
        (props.on_complete)(false);
    }

    element! {
        Dialog(
            title: "Do you wish to disable auto-connect to IDE?".to_string(),
            subtitle: Some("You can also configure this in /config".to_string()),
            color: Some(theme.ide),
            on_cancel: move |_| cancelled.set(true),
        ) {
            YesNoSelect(
                values: vec!["no", "yes"],
                on_change: move |value: String| chosen.set(Some(value)),
            )
        }
    }
}

/// Maps to: CC `shouldShowDisableAutoConnectDialog` (`:103-106`).
pub fn should_show_disable_auto_connect_dialog() -> bool {
    !crate::utils::ide::is_supported_terminal()
        && crate::utils::config::load_global_config().auto_connect_ide == Some(true)
}

#[derive(Default, Props)]
struct YesNoSelectProps<'a> {
    /// In display order; the first is the `defaultValue`.
    values: Vec<&'static str>,
    on_change: HandlerMut<'a, String>,
}

/// L1 (inline Select state carrier, PORTING.md): the dialogs' `<Select>`, with
/// no `onCancel` of its own.
#[component]
fn YesNoSelect<'a>(
    props: &mut YesNoSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = props
        .values
        .iter()
        .map(|value| SelectOptionData {
            label: if *value == "yes" { "Yes" } else { "No" }.to_string(),
            value: value.to_string(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: options.first().map(|option| option.value.clone()),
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
