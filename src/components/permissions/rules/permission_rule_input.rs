//! Maps to: CC `components/permissions/rules/PermissionRuleInput.tsx`.

use crate::components::design_system::themed_text::ThemedText;
use crate::components::text_input::TextInput;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use crate::types::permissions::{PermissionBehavior, PermissionRuleValue};
use crate::utils::permissions::permission_rule_parser::{
    permission_rule_value_from_string, permission_rule_value_to_string,
};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRuleInputSubmit {
    pub rule_value: PermissionRuleValue,
    pub rule_behavior: PermissionBehavior,
}

/// Maps to: CC `PermissionRuleInput.tsx#handleSubmit`.
pub fn permission_rule_input_submit(
    value: &str,
    rule_behavior: PermissionBehavior,
) -> Option<PermissionRuleInputSubmit> {
    let trimmed = value.js_trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PermissionRuleInputSubmit {
        rule_value: permission_rule_value_from_string(trimmed),
        rule_behavior,
    })
}

fn behavior_label(behavior: PermissionBehavior) -> &'static str {
    match behavior {
        PermissionBehavior::Allow => "allow",
        PermissionBehavior::Deny => "deny",
        PermissionBehavior::Ask => "ask",
    }
}

#[derive(Default, Props)]
pub struct PermissionRuleInputProps<'a> {
    pub rule_behavior: Option<PermissionBehavior>,
    pub on_submit: HandlerMut<'a, PermissionRuleInputSubmit>,
    pub on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `PermissionRuleInput.tsx:30-106#PermissionRuleInput`.
#[component]
pub fn PermissionRuleInput<'a>(
    props: &mut PermissionRuleInputProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let behavior = props.rule_behavior.unwrap_or(PermissionBehavior::Allow);
    let input_value = hooks.use_state(String::new);
    let cursor_offset = hooks.use_state(|| 0usize);
    let mut pending_submit = hooks.use_state(|| None::<String>);
    let mut pending_cancel = hooks.use_state(|| false);
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        || true,
        move || {
            pending_cancel.set(true);
            true
        },
    );
    let (columns, _) = hooks.use_terminal_size();
    let submitted = pending_submit.read().clone();
    if let Some(value) = submitted {
        pending_submit.set(None);
        if let Some(value) = permission_rule_input_submit(&value, behavior) {
            (props.on_submit)(value);
        }
    }
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }
    let mut web = StyledSegment::new(permission_rule_value_to_string(&PermissionRuleValue::new(
        crate::tools::web_fetch_tool::prompt::WEB_FETCH_TOOL_NAME,
        None,
    )));
    web.styles.bold = Some(true);
    let mut bash = StyledSegment::new(permission_rule_value_to_string(&PermissionRuleValue::new(
        crate::tools::bash_tool::tool_name::BASH_TOOL_NAME,
        Some("ls:*".to_string()),
    )));
    bash.styles.bold = Some(true);
    let example = vec![
        StyledSegment::new(
            "Permission rules are a tool name, optionally followed by a specifier in parentheses.\ne.g., ",
        ),
        web,
        StyledSegment::new(" or "),
        bash,
    ];
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Column, gap: 1u32, border_style: BorderStyle::Round, padding_left: 1u32, padding_right: 1u32, border_color: theme.permission) {
                Text(content: format!("Add {} permission rule", behavior_label(behavior)), color: theme.permission, weight: Weight::Bold)
                View(flex_direction: FlexDirection::Column) {
                    Text(segments: Some(example), wrap: TextWrap::Wrap)
                    View(border_dim_color: true, border_style: BorderStyle::Round, margin_top: 1u32, margin_bottom: 1u32, padding_left: 1u32) {
                        // CC BaseTextInput handles Escape without stopping the later
                        // PermissionRuleInput Settings listener. The native input
                        // consumes editing events, so restore that cancel lane.
                        TextInput(value: Some(input_value), cursor_offset: Some(cursor_offset), show_cursor: true,
                            escape_event_passthrough: true,
                            columns: columns.saturating_sub(6) as usize,
                            placeholder: Some(format!("Enter permission rule{}", crate::constants::figures::figures().ellipsis)),
                            on_submit: move |value| pending_submit.set(Some(value)),
                        )
                    }
                }
            }
            View(margin_left: 3u32) {
                ThemedText(content: exit_state.key_name.map(|key| format!("Press {key} again to exit")).unwrap_or_else(|| "Enter to submit · Esc to cancel".to_string()), dim_color: true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    #[derive(Default, Props)]
    struct PermissionInputTestProvidersProps {
        children: Vec<AnyElement<'static>>,
    }

    struct PermissionInputTestProviders;

    impl Component for PermissionInputTestProviders {
        type Props<'a> = PermissionInputTestProvidersProps;

        fn new(_props: &Self::Props<'_>) -> Self {
            Self
        }

        fn update(
            &mut self,
            props: &mut Self::Props<'_>,
            mut hooks: Hooks,
            updater: &mut ComponentUpdater,
        ) {
            let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
            // Match ContextProvider's retained move-only children: local runtime
            // updates borrow the same subtree instead of draining its props.
            let mut context = Context::owned(runtime);
            updater.set_transparent_layout(true);
            updater.update_children(props.children.iter_mut(), Some(context.borrow()));
        }
    }

    fn input_test_providers(child: AnyElement<'static>) -> AnyElement<'static> {
        crate::utils::process_runtime::initialize_test_process_runtime();
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                PermissionInputTestProviders {
                    ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                        FocusScope(handle_keys: false) { #(Some(child)) }
                    }
                }
            }
        }.into_any()
    }

    #[test]
    fn permission_rule_input_trim_matches_official_ecmascript_boundary() {
        assert!(permission_rule_input_submit("\u{feff} ", PermissionBehavior::Allow).is_none());
        assert_eq!(
            permission_rule_input_submit("\u{85}", PermissionBehavior::Ask)
                .unwrap()
                .rule_value
                .tool_name,
            "\u{85}"
        );
        assert_eq!(
            permission_rule_input_submit("\u{feff}Bash(ls:*)\u{feff}", PermissionBehavior::Deny)
                .unwrap()
                .rule_value
                .rule_content
                .as_deref(),
            Some("ls:*")
        );
    }
}
