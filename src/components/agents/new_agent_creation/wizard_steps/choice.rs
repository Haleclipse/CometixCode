use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use iocraft::prelude::*;

/// CC `select.tsx:206-207` `visibleOptionCount = 5` when the caller passes
/// none.
const DEFAULT_VISIBLE_OPTION_COUNT: usize = 5;

#[derive(Default, Props)]
pub struct WizardChoiceProps<'a> {
    pub options: Vec<SelectOptionData>,
    pub on_select: HandlerMut<'a, String>,
    pub on_cancel: HandlerMut<'a, ()>,
}

/// Every CC caller (LocationStep, MethodStep, MemoryStep, AgentsMenu) mounts
/// a plain `<Select options onChange onCancel>`: the default compact layout,
/// numbered rows, and the Select's own input (`use-select-input.ts`) — the
/// arrow and accept bindings, number keys picking a row, `onCancel` on
/// Escape.
#[component]
pub fn WizardChoice<'a>(
    props: &mut WizardChoiceProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(DEFAULT_VISIBLE_OPTION_COUNT),
            values: props
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: props
                .options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    disabled: option.disabled,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(value) = events.take_accepted() {
        (props.on_select)(value);
    }
    if events.take_cancelled() {
        (props.on_cancel)(());
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: props.options.clone(),
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::Compact,
        )
    }
}
