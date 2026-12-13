//! Maps to: CC `components/ChannelDowngradeDialog.tsx`.
//!
//! The dialog owns its keys: its Select reports the choice through
//! `on_choice`, and its Dialog's `confirm:no` (Esc / n) reports `Cancel`.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelDowngradeChoice {
    Downgrade,
    Stay,
    Cancel,
}

impl ChannelDowngradeChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Downgrade => "downgrade",
            Self::Stay => "stay",
            Self::Cancel => "cancel",
        }
    }

    pub fn from_value(value: &str) -> Option<Self> {
        match value {
            "downgrade" => Some(Self::Downgrade),
            "stay" => Some(Self::Stay),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

#[derive(Default, Props)]
pub struct ChannelDowngradeDialogProps<'a> {
    pub current_version: String,
    /// CC `onChoice`.
    pub on_choice: HandlerMut<'a, ChannelDowngradeChoice>,
}

/// Maps to: CC `ChannelDowngradeDialog.tsx:42-54` `<Select options>`.
pub fn channel_downgrade_options(current_version: &str) -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Allow possible downgrade to stable version".to_string(),
            value: ChannelDowngradeChoice::Downgrade.as_str().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: format!("Stay on current version ({current_version}) until stable catches up"),
            value: ChannelDowngradeChoice::Stay.as_str().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC `ChannelDowngradeDialog.tsx:17-57`.
#[component]
pub fn ChannelDowngradeDialog<'a>(
    props: &mut ChannelDowngradeDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let options = channel_downgrade_options(&props.current_version);
    // CC :42-54 `<Select options onChange={handleSelect}>`: the default
    // five-row viewport, no default value, no cancel of its own.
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
    // CC :21-23 `handleSelect`.
    if let Some(choice) = events
        .take_accepted()
        .as_deref()
        .and_then(ChannelDowngradeChoice::from_value)
    {
        (props.on_choice)(choice);
    }
    // CC :25-27 `handleCancel`. The Dialog's handler cannot hold this
    // component's `HandlerMut`; it sets a flag the next render hands on.
    let mut pending_cancel = hooks.use_state(|| false);
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_choice)(ChannelDowngradeChoice::Cancel);
    }

    let navigation = state.navigation.snapshot();
    let focused_index = navigation.focused_index().unwrap_or(0);

    // CC :29-56.
    element! {
        Dialog(
            title: "Switch to Stable Channel".to_string(),
            on_cancel: move |_| pending_cancel.set(true),
            color: Some(theme.permission),
            hide_border: true,
            hide_input_guide: true,
        ) {
            Text(
                content: format!(
                    "The stable channel may have an older version than what you're currently running ({}).",
                    props.current_version
                ),
                wrap: TextWrap::Wrap,
            )
            Text(content: "How would you like to handle this?".to_string(), color: theme.inactive)
            Select(
                is_disabled: false,
                hide_indexes: false,
                visible_option_count: navigation.visible_option_count,
                options: options,
                focused_index: focused_index,
                visible_from_index: navigation.visible_from_index,
                layout: SelectLayout::Compact,
            )
        }
    }
}
