//! Maps to: CC `components/hooks/SelectEventMode.tsx`.

use super::{use_select_bindings, visible_from_index};
use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{Select, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::constants::figures;
use crate::services::hooks::HookEvent;
use crate::utils::hooks::hooks_config_manager::{HOOK_MENU_EVENTS, HookEventMetadata};
use crate::utils::string_utils::plural;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::{BTreeMap, HashMap};

#[derive(Props)]
pub struct SelectEventModeProps<'a> {
    pub hook_event_metadata: HashMap<HookEvent, HookEventMetadata>,
    pub hooks_by_event: HashMap<HookEvent, usize>,
    pub total_hooks_count: usize,
    pub restricted_by_policy: bool,
    pub on_select_event: HandlerMut<'a, HookEvent>,
    pub on_cancel: HandlerMut<'a, ()>,
}

impl Default for SelectEventModeProps<'_> {
    fn default() -> Self {
        Self {
            hook_event_metadata: HashMap::new(),
            hooks_by_event: HashMap::new(),
            total_hooks_count: 0,
            restricted_by_policy: false,
            on_select_event: HandlerMut::default(),
            on_cancel: HandlerMut::default(),
        }
    }
}

/// Maps to: CC `SelectEventMode`.
#[component]
pub fn SelectEventMode<'a>(
    props: &mut SelectEventModeProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut focused_index = hooks.use_state(|| 0usize);
    let mut pending_selection = hooks.use_state(|| Option::<usize>::None);
    let mut pending_cancel = hooks.use_state(|| false);

    let events = HOOK_MENU_EVENTS
        .iter()
        .copied()
        .filter(|event| props.hook_event_metadata.contains_key(event))
        .collect::<Vec<_>>();
    if focused_index.get() >= events.len() {
        focused_index.set(events.len().saturating_sub(1));
    }

    let selected_index = { *pending_selection.read() };
    if let Some(index) = selected_index {
        pending_selection.set(None);
        if let Some(event) = events.get(index).copied() {
            (props.on_select_event)(event);
        }
    }
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }

    use_select_bindings(&mut hooks, events.len(), focused_index, pending_selection);

    let options = events
        .iter()
        .map(|event| {
            let count = props.hooks_by_event.get(event).copied().unwrap_or(0);
            let name = event.as_str();
            SelectOptionData {
                label: if count > 0 {
                    format!("{name} ({count})")
                } else {
                    name.to_string()
                },
                // CC passes no `dimDescription`, so Select dims the summary.
                description: props
                    .hook_event_metadata
                    .get(event)
                    .map(|metadata| metadata.summary.to_string()),
                value: name.to_string(),
                ..SelectOptionData::default()
            }
        })
        .collect::<Vec<_>>();
    // CC `:72-76`: a counted label is `<Text>{name} <Text color="suggestion">
    // ({count})</Text></Text>`.
    let option_labels = events
        .iter()
        .filter_map(|event| {
            let count = props.hooks_by_event.get(event).copied().unwrap_or(0);
            (count > 0).then(|| {
                let name = event.as_str();
                let mut counter = StyledSegment::new(format!("({count})"));
                counter.styles.color = Some(theme.suggestion);
                (
                    name.to_string(),
                    vec![StyledSegment::new(format!("{name} ")), counter],
                )
            })
        })
        .collect::<BTreeMap<String, SelectOptionLabel>>();
    let subtitle = format!(
        "{} {} configured",
        props.total_hooks_count,
        plural(props.total_hooks_count, "hook", None)
    );
    let info = figures::get().info.to_string();
    let mut pending_cancel_for_dialog = pending_cancel;

    element! {
        Dialog(
            title: "Hooks".to_string(),
            subtitle: Some(subtitle),
            on_cancel: move |_| pending_cancel_for_dialog.set(true),
        ) {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                #(if props.restricted_by_policy {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            Text(
                                content: format!("{info} Hooks Restricted by Policy"),
                                color: theme.suggestion,
                                wrap: TextWrap::Wrap,
                            )
                            Text(
                                content: "Only hooks from managed settings can run. User-defined hooks from ~/.claude/settings.json, .claude/settings.json, and .claude/settings.local.json are blocked.".to_string(),
                                color: theme.inactive,
                                wrap: TextWrap::Wrap,
                            )
                        }
                    })
                } else { None })
                View(flex_direction: FlexDirection::Column) {
                    // CC `:55-59`: the Link sits inside the `<Text dimColor>`
                    // flow and takes its `inactive` foreground.
                    View(flex_direction: FlexDirection::Row) {
                        Text(
                            segments: Some({
                                let mut text = StyledSegment::new(format!("{info} This menu is read-only. To add or modify hooks, edit settings.json directly or ask Claude. "));
                                text.styles.color = Some(theme.inactive);
                                let mut link = link_segment(
                                    "https://code.claude.com/docs/en/hooks".to_string(),
                                    Some("Learn more".to_string()),
                                    None,
                                    None,
                                );
                                link.styles.color = Some(theme.inactive);
                                vec![text, link]
                            }),
                            wrap: TextWrap::Wrap,
                        )
                    }
                }
                View(flex_direction: FlexDirection::Column) {
                    Select(
                        options: options,
                        option_labels: option_labels,
                        focused_index: focused_index.get(),
                        visible_option_count: 5usize,
                        visible_from_index: visible_from_index(focused_index.get(), events.len()),
                    )
                }
            }
        }
    }
}
