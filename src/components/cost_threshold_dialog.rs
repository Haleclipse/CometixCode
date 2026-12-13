//! Maps to: CC `components/CostThresholdDialog.tsx`.
//!
//! Official REPL usage persists `hasAcknowledgedCostThreshold` and logs
//! `tengu_cost_threshold_acknowledged` after `onDone`. This component mirrors
//! only the official dialog boundary: render the warning, costs link, and call
//! `on_done`. Persistence and analytics remain outside this safe UI slice.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use iocraft::prelude::*;

/// Maps to: CC `components/CostThresholdDialog.tsx` `Select` options.
pub fn cost_threshold_options() -> Vec<SelectOptionData> {
    vec![SelectOptionData {
        value: "ok".to_string(),
        label: "Got it, thanks!".to_string(),
        ..SelectOptionData::default()
    }]
}

#[derive(Default, Props)]
pub struct CostThresholdDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/CostThresholdDialog.tsx` `CostThresholdDialog`.
#[component]
pub fn CostThresholdDialog<'a>(
    props: &mut CostThresholdDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut pending_done = hooks.use_state(|| false);
    let options = cost_threshold_options();

    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "select:accept",
        crate::keybindings::types::ContextName::Select,
        || true,
        move || {
            pending_done.set(true);
            true
        },
    );

    if pending_done.get() {
        pending_done.set(false);
        (props.on_done)(());
    }

    element! {
        Dialog(
            title: "You've spent $5 on the Anthropic API this session.".to_string(),
            on_cancel: move |_| {
                pending_done.set(true);
            },
        ) {
            View(flex_direction: FlexDirection::Column) {
                Text(content: "Learn more about how to monitor your spending:".to_string())
                Link(url: "https://code.claude.com/docs/en/costs".to_string())
            }
            Select(
                options: options,
                focused_index: 0usize,
                visible_option_count: 1usize,
                layout: SelectLayout::CompactVertical,
                hide_indexes: true,
            )
        }
    }
}
