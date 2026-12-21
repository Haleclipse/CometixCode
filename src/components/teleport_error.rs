//! Maps to: CC `components/TeleportError.tsx`.
//!
//! Preconditions (`checkNeedsClaudeAiLogin`, `checkIsGitClean`) and shutdown
//! side effects remain in the teleport/runtime slice. This file ports the
//! official error prioritization and render branches from caller-provided state.

use crate::components::console_oauth_flow::{ConsoleOAuthFlow, ConsoleOAuthMode, ForceLoginMethod};
use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::components::teleport_stash::{TeleportStash, TeleportStashState};
use iocraft::prelude::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TeleportLocalErrorType {
    NeedsLogin,
    NeedsGitStash,
}

impl TeleportLocalErrorType {
    pub fn as_official_str(self) -> &'static str {
        match self {
            Self::NeedsLogin => "needsLogin",
            Self::NeedsGitStash => "needsGitStash",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeleportPreconditions {
    pub needs_claude_ai_login: bool,
    pub is_git_clean: bool,
}

#[derive(Default, Props)]
pub struct TeleportErrorProps {
    pub current_error: Option<TeleportLocalErrorType>,
    pub is_logging_in: bool,
    pub errors_to_ignore: Vec<TeleportLocalErrorType>,
    pub stash_state: TeleportStashState,
}

/// Maps to: CC `TeleportError.tsx#getTeleportErrors`.
pub fn get_teleport_errors_from_preconditions(
    preconditions: TeleportPreconditions,
) -> BTreeSet<TeleportLocalErrorType> {
    let mut errors = BTreeSet::new();
    if preconditions.needs_claude_ai_login {
        errors.insert(TeleportLocalErrorType::NeedsLogin);
    }
    if !preconditions.is_git_clean {
        errors.insert(TeleportLocalErrorType::NeedsGitStash);
    }
    errors
}

/// Maps to: CC `TeleportError.tsx#checkErrors` filtered-error priority.
pub fn select_current_teleport_error(
    errors: &BTreeSet<TeleportLocalErrorType>,
    errors_to_ignore: &[TeleportLocalErrorType],
) -> Option<TeleportLocalErrorType> {
    let ignored = errors_to_ignore.iter().copied().collect::<BTreeSet<_>>();
    if errors.contains(&TeleportLocalErrorType::NeedsLogin)
        && !ignored.contains(&TeleportLocalErrorType::NeedsLogin)
    {
        return Some(TeleportLocalErrorType::NeedsLogin);
    }
    if errors.contains(&TeleportLocalErrorType::NeedsGitStash)
        && !ignored.contains(&TeleportLocalErrorType::NeedsGitStash)
    {
        return Some(TeleportLocalErrorType::NeedsGitStash);
    }
    None
}

/// Maps to: CC `TeleportError.tsx` login dialog select options.
pub fn teleport_login_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Login with Claude account".to_string(),
            value: "login".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Exit".to_string(),
            value: "exit".to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC `components/TeleportError.tsx#TeleportError`.
#[component]
pub fn TeleportError(props: &TeleportErrorProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    // CC `:119-122` `<Text dimColor>` is ThemedText: the `inactive`
    // foreground, not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let Some(current_error) = props.current_error else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };

    match current_error {
        TeleportLocalErrorType::NeedsGitStash => element! {
            TeleportStash(state: props.stash_state.clone())
        }
        .into_any(),
        TeleportLocalErrorType::NeedsLogin => {
            if props.is_logging_in {
                // CC `onDone={handleLoginComplete}` (`:66-69`: leave the
                // login, check the errors again) needs TeleportError's own
                // state; this port renders caller-provided state.
                return element! {
                    ConsoleOAuthFlow(
                        mode: ConsoleOAuthMode::Login,
                        force_login_method: Some(ForceLoginMethod::ClaudeAi),
                    )
                }
                .into_any();
            }
            let options = teleport_login_options();
            element! {
                Dialog(title: "Log in to Claude".to_string()) {
                    // CC `:118-123`: two `<Text dimColor>` lines, default `wrap`.
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Teleport requires a Claude.ai account.".to_string(), color: inactive, wrap: TextWrap::Wrap)
                        Text(content: "Your Claude Pro/Max subscription will be used by Claude Code.".to_string(), color: inactive, wrap: TextWrap::Wrap)
                    }
                    Select(
                        options: options,
                        focused_index: 0usize,
                        visible_option_count: 2usize,
                        visible_from_index: 0usize,
                        layout: SelectLayout::Expanded,
                    )
                }
            }
            .into_any()
        }
    }
}
