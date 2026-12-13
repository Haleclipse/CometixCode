//! Maps to: CC
//! `components/permissions/EnterPlanModePermissionRequest/EnterPlanModePermissionRequest.tsx`.
//!
//! Ports the official enter-plan-mode confirmation dialog. It answers the row
//! itself, as CC's `handleResponse` (`:24-41`) does: yes moves the plan-mode
//! attachment state out of the current mode and allows with an explicit
//! session `setMode plan`; no rejects. The `tengu_plan_enter` event is not
//! sent.

use super::permission_dialog::PermissionDialog;
use super::worker_badge::WorkerBadgeProps;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::types::permissions::{
    PermissionMode, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterPlanModePermissionOptionValue {
    Yes,
    No,
}

impl EnterPlanModePermissionOptionValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnterPlanModePermissionOption {
    pub label: String,
    pub value: EnterPlanModePermissionOptionValue,
}

impl EnterPlanModePermissionOption {
    fn select(label: impl Into<String>, value: EnterPlanModePermissionOptionValue) -> Self {
        Self {
            label: label.into(),
            value,
        }
    }

    pub fn to_select_option(&self) -> SelectOptionData {
        SelectOptionData {
            label: self.label.clone(),
            description: None,
            dim_description: true,
            value: self.value.as_str().to_string(),
            disabled: false,
            input: None,
        }
    }
}

#[derive(Default, Props)]
pub struct EnterPlanModePermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// The row's answer: CC `toolUseConfirm.onAllow({}, [setMode plan])` or
    /// `toolUseConfirm.onReject()`.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

/// Maps to: CC `<Select options={[...]}>` in EnterPlanModePermissionRequest.
pub fn enter_plan_mode_permission_options() -> Vec<EnterPlanModePermissionOption> {
    vec![
        EnterPlanModePermissionOption::select(
            "Yes, enter plan mode",
            EnterPlanModePermissionOptionValue::Yes,
        ),
        EnterPlanModePermissionOption::select(
            "No, start implementing now",
            EnterPlanModePermissionOptionValue::No,
        ),
    ]
}

/// Maps to: CC `handleResponse`'s answers (`:24-41`): yes is
/// `onAllow({}, [{ type: 'setMode', mode: 'plan', destination: 'session' }])`,
/// no is `onReject()`.
pub fn enter_plan_mode_permission_response(
    value: EnterPlanModePermissionOptionValue,
) -> PermissionPromptResponse {
    match value {
        EnterPlanModePermissionOptionValue::Yes => {
            PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
                .with_permission_updates(vec![PermissionUpdate::SetMode {
                    destination: PermissionUpdateDestination::Session,
                    mode: PermissionMode::Plan,
                }])
        }
        EnterPlanModePermissionOptionValue::No => {
            PermissionPromptResponse::new(PermissionPromptChoice::Deny)
        }
    }
}

/// Maps to: CC `EnterPlanModePermissionRequest` render path.
#[component]
pub fn EnterPlanModePermissionRequest(
    props: &mut EnterPlanModePermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:20-22`.
    let tool_permission_context_mode =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.tool_permission_context.mode
        });
    let options = enter_plan_mode_permission_options();
    let select_options = options
        .iter()
        .map(EnterPlanModePermissionOption::to_select_option)
        .collect::<Vec<_>>();

    // CC `:70-77` `<Select options onChange={handleResponse}
    // onCancel={() => handleResponse('no')}>`: numbered, the default viewport.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: select_options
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
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled();
    let chosen = accepted
        .and_then(|value| {
            options
                .iter()
                .find(|option| option.value.as_str() == value)
                .map(|option| option.value)
        })
        .or(cancelled.then_some(EnterPlanModePermissionOptionValue::No));
    if let Some(value) = chosen {
        match value {
            // CC `:25-35`: `handlePlanModeTransition(toolPermissionContextMode,
            // 'plan')` (`:31`) before the allow, from the mode the dialog
            // reads; the tool's own call runs once the mode is already plan.
            EnterPlanModePermissionOptionValue::Yes => {
                crate::bootstrap::state::handle_plan_mode_transition(
                    crate::utils::permissions::permission_mode::permission_mode_internal_name(
                        tool_permission_context_mode,
                    ),
                    "plan",
                );
            }
            // CC `:35-40`: `onDone(); onReject(); toolUseConfirm.onReject()`.
            EnterPlanModePermissionOptionValue::No => (props.on_reject)(()),
        }
        (props.on_select)(enter_plan_mode_permission_response(value));
    }
    let navigation = state.navigation.snapshot();

    element! {
        PermissionDialog(
            color: Some(theme.plan_mode),
            title: "Enter plan mode?".to_string(),
            worker_badge: props.worker_badge.clone(),
        ) {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32, padding_left: 1u32, padding_right: 1u32) {
                Text(content: "Claude wants to enter plan mode to explore and design an implementation approach.".to_string(), wrap: TextWrap::Wrap)
                View(margin_top: 1u32, flex_direction: FlexDirection::Column) {
                    Text(content: "In plan mode, Claude will:".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    Text(content: " · Explore the codebase thoroughly".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    Text(content: " · Identify existing patterns".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    Text(content: " · Design an implementation strategy".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    Text(content: " · Present a plan for your approval".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                }
                View(margin_top: 1u32) {
                    Text(content: "No code changes will be made until you approve the plan.".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                }
                View(margin_top: 1u32) {
                    Select(
                        options: select_options,
                        focused_index: navigation.focused_index().unwrap_or(0),
                        visible_from_index: navigation.visible_from_index,
                        visible_option_count: navigation.visible_option_count,
                        selected_value: state.committed_value(),
                    )
                }
            }
        }
    }
}
