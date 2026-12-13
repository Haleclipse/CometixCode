//! Maps to: CC `components/OutputStylePicker.tsx`.
//!
//! The picker loads the output styles itself, off the render frame (CC
//! :45-59), and owns its keys: its Select reports the chosen style through
//! `on_complete`, its Dialog's `confirm:no` (Esc / n) through `on_cancel`.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::constants::output_styles::{OutputStyleConfig, built_in_output_styles_ordered};
use iocraft::prelude::*;

pub(crate) const DEFAULT_OUTPUT_STYLE_LABEL: &str = "Default";
pub(crate) const DEFAULT_OUTPUT_STYLE_DESCRIPTION: &str =
    "Claude completes coding tasks efficiently and provides concise responses";

/// Maps to: CC `components/OutputStylePicker.tsx`:13-27 `mapConfigsToOptions(...)`.
pub(crate) fn map_configs_to_options(
    styles: &[(String, Option<OutputStyleConfig>)],
) -> Vec<SelectOptionData> {
    styles
        .iter()
        .map(|(style, config)| SelectOptionData {
            label: config
                .as_ref()
                .map(|config| config.name.clone())
                .unwrap_or_else(|| DEFAULT_OUTPUT_STYLE_LABEL.to_string()),
            value: style.to_string(),
            description: Some(
                config
                    .as_ref()
                    .map(|config| config.description.clone())
                    .unwrap_or_else(|| DEFAULT_OUTPUT_STYLE_DESCRIPTION.to_string()),
            ),
            dim_description: true,
            disabled: false,
            input: None,
        })
        .collect()
}

pub(crate) fn output_style_options_for_cwd(cwd: &std::path::Path) -> Vec<SelectOptionData> {
    // Maps to CC `OutputStylePicker` `useEffect` loading
    // `getAllOutputStyles(getCwd()).then(mapConfigsToOptions)`.
    map_configs_to_options(&crate::constants::output_styles::get_all_output_styles_ordered(cwd))
}

#[derive(Default, Props)]
pub(crate) struct OutputStylePickerProps<'a> {
    /// CC `initialStyle`: the Select's `defaultValue`, the committed mark.
    pub initial_style: String,
    /// CC `onComplete(style)`.
    pub on_complete: HandlerMut<'a, String>,
    /// CC `onCancel`, the Dialog's `confirm:no`.
    pub on_cancel: HandlerMut<'a, ()>,
    pub is_standalone_command: bool,
}

/// Maps to: CC `components/OutputStylePicker.tsx:36-95`.
#[component]
pub(crate) fn OutputStylePicker<'a>(
    props: &mut OutputStylePickerProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    // CC :42-43 `styleOptions` / `isLoading`: `None` until the load settles.
    let mut style_options = hooks.use_state(|| None::<Vec<SelectOptionData>>);
    // CC :45-59: load every style, custom ones included, on mount; on error
    // fall back to the built-ins. The markdown directories are read on a
    // thread, never in a render frame; a panicking load drops the sender.
    hooks.use_future(async move {
        let (sender, receiver) = futures::channel::oneshot::channel();
        // CC :47 `getAllOutputStyles(getCwd())`, read before the thread.
        let cwd = crate::utils::cwd::get_cwd();
        let _ = std::thread::Builder::new()
            .name("output-style-picker-load".to_string())
            .spawn(move || {
                let _ = sender.send(output_style_options_for_cwd(&cwd));
            });
        let options = receiver
            .await
            .unwrap_or_else(|_| map_configs_to_options(&built_in_output_styles_ordered()));
        style_options.set(Some(options));
    });
    let is_loading = style_options.read().is_none();
    let options = style_options.read().clone().unwrap_or_default();

    // CC :85-90 `<Select options onChange visibleOptionCount={10}
    // defaultValue={initialStyle}>`, mounted once loaded — until then it
    // takes no keys. `defaultValue` marks the committed style; focus starts
    // on the first option, as CC's Select passes no focus value. The hooks
    // live here rather than in an inline-Select carrier (PORTING.md): the
    // Select only ever goes from absent to shown, once per picker, while
    // loading `is_disabled` unregisters its keys, and the empty-to-loaded
    // options reset leaves the state a fresh mount would have.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(10),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: Some(props.initial_style.clone()),
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            is_disabled: is_loading,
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
    // CC :61-67 `handleStyleSelect`.
    if let Some(style) = events.take_accepted() {
        (props.on_complete)(style);
    }
    // The Dialog's handler cannot hold this component's `HandlerMut`; it
    // sets a flag the next render hands to `onCancel`.
    let mut pending_cancel = hooks.use_state(|| false);
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }

    let navigation = state.navigation.snapshot();
    let focused_index = navigation.focused_index().unwrap_or(0);
    let hide_input_guide = !props.is_standalone_command;
    let hide_border = !props.is_standalone_command;

    // CC :69-94.
    element! {
        Dialog(
            title: "Preferred output style".to_string(),
            on_cancel: move |_| pending_cancel.set(true),
            hide_input_guide: hide_input_guide,
            hide_border: hide_border,
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                View(margin_top: 1u32) {
                    Text(content: "This changes how Claude Code communicates with you".to_string(), color: theme.inactive)
                }
                #(if is_loading {
                    element! { Text(content: "Loading output styles…".to_string(), color: theme.inactive) }.into_any()
                } else {
                    element! {
                        Select(
                            is_disabled: false,
                            hide_indexes: false,
                            visible_option_count: navigation.visible_option_count,
                            options: options,
                            focused_index: focused_index,
                            selected_value: state.committed_value(),
                            visible_from_index: navigation.visible_from_index,
                            layout: SelectLayout::Compact,
                        )
                    }.into_any()
                })
            }
        }
    }
}
