//! Maps to: CC `components/teams/TeamStatus.tsx:1-53`.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct TeamStatusProps {
    /// Team member names; `team-lead` is excluded from the teammate count.
    pub member_names: Vec<String>,
    pub teams_selected: bool,
    pub show_hint: bool,
}

#[component]
pub fn TeamStatus(props: &TeamStatusProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let count = props
        .member_names
        .iter()
        .filter(|name| name.as_str() != "team-lead")
        .count();
    if count == 0 {
        return element! { Fragment }.into_any();
    }
    let theme = hooks.use_context::<Theme>();
    element! { View(flex_direction: FlexDirection::Row) {
        Text(content: format!("{count} {}", if count == 1 { "teammate" } else { "teammates" }), color: theme.background, invert: props.teams_selected)
        #((props.show_hint && props.teams_selected).then(|| element! { Text(content: " · Enter to view".to_string(), color: theme.inactive) }))
    }}.into_any()
}
