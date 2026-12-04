//! Maps to: CC
//! `components/permissions/BashPermissionRequest/BashPermissionRequest.tsx`.
//!
//! This module ports the Bash-specific permission dialog boundary: command
//! rendering, sandbox/classifier subtitle copy, Bash option construction, and
//! footer hints. The official sed-edit branch is handled by
//! `SedEditPermissionRequest` at the permission dispatch boundary so approved
//! input can carry `_simulatedSedEdit`. Expensive runtime decisions (classifier
//! RPCs, destructive command analysis, permission-explainer side queries, shell
//! feedback persistence) stay outside this component and are supplied as
//! explicit snapshots until their official slices are ported.

pub mod bash_tool_use_options;

use self::bash_tool_use_options::{
    BashPermissionOption, BashToolUseOptionValue, BashToolUseOptionsInput, bash_tool_use_options,
};
use super::permission_decision_debug_info::PermissionDecisionDebugInfo;
use super::permission_dialog::PermissionDialog;
use super::permission_explanation::{
    PermissionExplainerContent, PermissionExplanationLoadState, permission_explainer_footer_hint,
    use_permission_explanation,
};
use super::permission_rule_explanation::{PermissionRuleExplanation, PermissionRuleToolType};
use super::use_shell_permission_feedback::{
    ShellPermissionFeedbackState, count_shell_permission_escape, handle_shell_focus,
    handle_shell_input_mode_toggle, handle_shell_reject,
};
use super::worker_badge::WorkerBadgeProps;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::constants::figures::MAIN_SYMBOLS;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::tools::bash_tool::ui::render_tool_use_message;
use crate::types::message::Message;
use crate::types::permissions::{
    PermissionBehavior, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::permissions::bash_classifier::create_prompt_rule_content;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

pub const BASH_PERMISSION_CHECKING_TEXT: &str = "Attempting to auto-approve…";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BashClassifierStatus {
    #[default]
    None,
    AutoApproved {
        matched_rule: Option<String>,
    },
    Checking,
    RequiresManualApproval,
}

#[derive(Default, Props)]
pub struct BashPermissionRequestProps<'a> {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    pub suggestions: Vec<PermissionUpdate>,
    pub runtime_permission_result:
        Option<crate::utils::permissions::permission_result::PermissionDecision>,
    pub debug_option_enabled: bool,
    pub sandboxing_enabled: bool,
    pub is_sandboxed: bool,
    pub classifier_status: BashClassifierStatus,
    pub destructive_warning: Option<String>,
    pub explainer_visible: bool,
    pub explainer_enabled: bool,
    pub explainer_load_state: PermissionExplanationLoadState,
    pub messages: Arc<Vec<Message>>,
    pub editable_prefix: Option<String>,
    pub editable_prefix_input_enabled: bool,
    pub classifier_review_options_enabled: bool,
    pub classifier_description: Option<String>,
    pub initial_classifier_description_empty: bool,
    pub yes_input_mode: bool,
    pub no_input_mode: bool,
    pub current_cwd: Option<String>,
    pub on_select: HandlerMut<'a, BashPermissionSelection>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BashPermissionSelection {
    pub value: BashToolUseOptionValue,
    pub accept_feedback: Option<String>,
    pub reject_feedback: Option<String>,
    pub editable_prefix: Option<String>,
    pub classifier_description: Option<String>,
}

impl BashPermissionSelection {
    pub fn new(value: BashToolUseOptionValue) -> Self {
        Self {
            value,
            accept_feedback: None,
            reject_feedback: None,
            editable_prefix: None,
            classifier_description: None,
        }
    }
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Bash".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Bash", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

/// Maps to: CC `BashPermissionRequest.tsx:92-94`
/// `const { command, description } = BashTool.inputSchema.parse(toolUseConfirm.input)`.
///
/// CC destructures the parsed input and has no fallback — a missing `command`
/// is a zod throw, not a substitution. The port used to fall back to
/// `request.input_summary`, which after #123 is the permission-RULE-content
/// projection rather than a display string; it happened to equal the command
/// for Bash, so it hid rather than fixed the missing field.
pub fn bash_command_from_request(request: &PermissionRequestData) -> String {
    request
        .input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Maps to: CC optional `description` from `BashTool.inputSchema`.
pub fn bash_description_from_request(request: &PermissionRequestData) -> Option<String> {
    request
        .input
        .get("description")
        .and_then(serde_json::Value::as_str)
        .filter(|description| !description.trim().is_empty())
        .map(str::to_string)
}

/// Maps to: CC Bash dialog title selection when sandboxing is enabled but this
/// command is not sandboxed.
pub fn bash_permission_title(sandboxing_enabled: bool, is_sandboxed: bool) -> &'static str {
    if sandboxing_enabled && !is_sandboxed {
        "Bash command (unsandboxed)"
    } else {
        "Bash command"
    }
}

/// Maps to: CC `classifierSubtitle` construction.
pub fn bash_classifier_subtitle(status: &BashClassifierStatus) -> Option<String> {
    match status {
        BashClassifierStatus::None => None,
        BashClassifierStatus::AutoApproved { matched_rule } => {
            let mut subtitle = format!("{} Auto-approved", MAIN_SYMBOLS.tick);
            if let Some(rule) = matched_rule.as_deref().filter(|rule| !rule.is_empty()) {
                subtitle.push_str(&format!(" · matched \"{rule}\""));
            }
            Some(subtitle)
        }
        BashClassifierStatus::Checking => Some(BASH_PERMISSION_CHECKING_TEXT.to_string()),
        BashClassifierStatus::RequiresManualApproval => {
            Some("Requires manual approval".to_string())
        }
    }
}

/// Maps to: CC `onSelect(...)` branches: plain yes allows once, persistent
/// yes variants add allow rules/descriptions, and no rejects.
pub fn bash_tool_use_option_to_prompt_choice(
    value: BashToolUseOptionValue,
) -> PermissionPromptChoice {
    match value {
        BashToolUseOptionValue::Yes => PermissionPromptChoice::AllowOnce,
        BashToolUseOptionValue::YesApplySuggestions
        | BashToolUseOptionValue::YesPrefixEdited
        | BashToolUseOptionValue::YesClassifierReviewed => PermissionPromptChoice::AlwaysAllow,
        BashToolUseOptionValue::No => PermissionPromptChoice::Deny,
    }
}

/// CC `feedback.trim()`, JavaScript's whitespace set.
fn trimmed_option(value: Option<&str>) -> Option<String> {
    value
        .map(JsTrim::js_trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Maps to CC `BashPermissionRequest.tsx#onSelect` calling
/// `toolUseConfirm.onAllow(toolUseConfirm.input, permissionUpdates, feedback)`
/// or `toolUseConfirm.onReject(feedback)`.
pub fn bash_tool_use_selection_to_prompt_response(
    selection: &BashPermissionSelection,
    request: &PermissionRequestData,
    suggestions: &[PermissionUpdate],
) -> PermissionPromptResponse {
    let choice = bash_tool_use_option_to_prompt_choice(selection.value);
    let mut response = PermissionPromptResponse::new(choice);
    match selection.value {
        BashToolUseOptionValue::Yes => {
            response = response.with_permission_updates(Vec::new());
            if let Some(feedback) = trimmed_option(selection.accept_feedback.as_deref()) {
                response = response.with_feedback(feedback);
            }
        }
        BashToolUseOptionValue::YesApplySuggestions => {
            response = response.with_permission_updates(suggestions.to_vec());
        }
        BashToolUseOptionValue::YesPrefixEdited => {
            response = response.with_permission_updates(
                selection
                    .editable_prefix
                    .as_deref()
                    .map(str::trim)
                    .filter(|prefix| !prefix.is_empty())
                    .map(|prefix| {
                        vec![PermissionUpdate::AddRules {
                            destination: PermissionUpdateDestination::LocalSettings,
                            behavior: PermissionBehavior::Allow,
                            rules: vec![crate::types::permissions::PermissionRuleValue::new(
                                request.tool_name.clone(),
                                Some(prefix.to_string()),
                            )],
                        }]
                    })
                    .unwrap_or_default(),
            );
        }
        BashToolUseOptionValue::YesClassifierReviewed => {
            response = response.with_permission_updates(
                selection
                    .classifier_description
                    .as_deref()
                    .map(str::trim)
                    .filter(|description| !description.is_empty())
                    .map(|description| {
                        vec![PermissionUpdate::AddRules {
                            destination: PermissionUpdateDestination::Session,
                            behavior: PermissionBehavior::Allow,
                            rules: vec![crate::types::permissions::PermissionRuleValue::new(
                                request.tool_name.clone(),
                                Some(create_prompt_rule_content(description)),
                            )],
                        }]
                    })
                    .unwrap_or_default(),
            );
        }
        BashToolUseOptionValue::No => {
            if let Some(feedback) = trimmed_option(selection.reject_feedback.as_deref()) {
                response = response.with_feedback(feedback);
            }
        }
    }
    response
}

/// Backwards-compatible value adapter for tests and callers that do not collect
/// shell feedback yet.
pub fn bash_tool_use_option_to_prompt_response(
    value: BashToolUseOptionValue,
    request: &PermissionRequestData,
    suggestions: &[PermissionUpdate],
    editable_prefix: Option<&str>,
) -> PermissionPromptResponse {
    let mut selection = BashPermissionSelection::new(value);
    selection.editable_prefix = editable_prefix.map(str::to_string);
    selection.classifier_description = editable_prefix.map(str::to_string);
    bash_tool_use_selection_to_prompt_response(&selection, request, suggestions)
}

/// The directory the "don't ask again … commands in <dir>" label names: CC
/// `shellPermissionHelpers.tsx:170` reads `getOriginalCwd()`.
fn current_cwd(props: &BashPermissionRequestProps<'_>) -> String {
    props.current_cwd.clone().unwrap_or_else(|| {
        crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string()
    })
}

fn build_options(
    props: &BashPermissionRequestProps<'_>,
    yes_input_mode: bool,
    no_input_mode: bool,
    editable_prefix: Option<String>,
    classifier_description: Option<String>,
    existing_allow_descriptions: Vec<String>,
) -> Vec<BashPermissionOption> {
    bash_tool_use_options(BashToolUseOptionsInput {
        suggestions: props.suggestions.clone(),
        classifier_review_options_enabled: props.classifier_review_options_enabled,
        classifier_description,
        initial_classifier_description_empty: props.initial_classifier_description_empty,
        existing_allow_descriptions,
        yes_input_mode,
        no_input_mode,
        editable_prefix,
        editable_prefix_input_enabled: props.editable_prefix_input_enabled,
        current_cwd: current_cwd(props),
        ..BashToolUseOptionsInput::default()
    })
}

fn sync_feedback_text(
    state: &mut ShellPermissionFeedbackState,
    accept_feedback: &str,
    reject_feedback: &str,
) {
    state.accept_feedback = accept_feedback.to_string();
    state.reject_feedback = reject_feedback.to_string();
}

/// Maps to: CC `BashPermissionRequest` non-sed command path.
#[component]
pub fn BashPermissionRequest<'a>(
    props: &mut BashPermissionRequestProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `BashPermissionRequest.tsx:144`.
    let tool_permission_context = crate::state::app_state::use_app_state(&mut hooks, |state| {
        Arc::clone(&state.tool_permission_context)
    });
    let mut show_permission_debug = hooks.use_state(|| false);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "permission:toggleDebug",
        ContextName::Confirmation,
        || true,
        move || {
            show_permission_debug.set(!show_permission_debug.get());
            true
        },
    );
    let request = props.request.clone().unwrap_or_else(default_request);
    // CC `BashPermissionRequest.tsx:306`.
    super::hooks::use_permission_request_logging(&mut hooks, &request.tool_use_id);
    let explanation = use_permission_explanation(
        &mut hooks,
        props.explainer_enabled,
        props.explainer_visible,
        props.explainer_load_state.clone(),
        request.tool_name.clone(),
        request.input.clone(),
        (!request.description.is_empty()).then(|| request.description.clone()),
        Arc::clone(&props.messages),
    );
    props.explainer_visible = explanation.visible();
    props.explainer_load_state = explanation.load_state();
    let command = bash_command_from_request(&request);
    let input_description = bash_description_from_request(&request);
    let title = bash_permission_title(props.sandboxing_enabled, props.is_sandboxed).to_string();
    let subtitle = bash_classifier_subtitle(&props.classifier_status);
    let classifier_auto_approved = matches!(
        props.classifier_status,
        BashClassifierStatus::AutoApproved { .. }
    );
    let app_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let mut feedback_state = hooks.use_state(ShellPermissionFeedbackState::default);
    let accept_feedback = hooks.use_state(String::new);
    let reject_feedback = hooks.use_state(String::new);
    let editable_prefix_value =
        hooks.use_state(|| props.editable_prefix.clone().unwrap_or_default());
    let classifier_description_value =
        hooks.use_state(|| props.classifier_description.clone().unwrap_or_default());

    let feedback_snapshot = feedback_state.read().clone();
    let yes_input_mode = props.yes_input_mode || feedback_snapshot.yes_input_mode;
    let no_input_mode = props.no_input_mode || feedback_snapshot.no_input_mode;
    let editable_prefix_for_options = props
        .editable_prefix
        .as_ref()
        .map(|_| editable_prefix_value.read().clone());
    let classifier_description_for_options = props
        .classifier_description
        .as_ref()
        .map(|_| classifier_description_value.read().clone());
    let mut options = build_options(
        props,
        yes_input_mode,
        no_input_mode,
        editable_prefix_for_options,
        classifier_description_for_options,
        // CC `:308-311`.
        crate::utils::permissions::bash_classifier::get_bash_prompt_allow_descriptions(
            &*tool_permission_context,
        ),
    );
    if classifier_auto_approved {
        for option in &mut options {
            option.disabled = true;
        }
    }
    // CC :574-593 `<Select options inlineDescriptions onChange={onSelect}
    // onCancel={() => handleReject()} onFocus={handleFocus}
    // onInputModeToggle={handleInputModeToggle}>`: the shared Select owns the
    // keys (arrows, digits, Tab, Esc) and registers the `select` overlay.
    // An input option starts from its `initialValue` (CC `select.tsx:231-239`);
    // what the user types comes back through `on_input_change`.
    let select_options = options
        .iter()
        .map(BashPermissionOption::to_select_option)
        .collect::<Vec<_>>();
    // CC mounts the Select only outside the debug view (`:533-545`): there its
    // keys and its `select` overlay are gone, and Esc is the REPL's.
    let debug_shown = show_permission_debug.get();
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
            is_disabled: classifier_auto_approved || debug_shown,
            has_on_cancel: !debug_shown,
            has_on_input_mode_toggle: true,
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    disabled: option.disabled,
                    is_input: option.input.is_some(),
                    input_has_value: option
                        .input
                        .as_ref()
                        .is_some_and(|input| !input.value.js_trim().is_empty()),
                    // `bashToolUseOptions.tsx`: every input option sets
                    // `allowEmptySubmitToCancel: true`.
                    allow_empty_submit_to_cancel: option.input.is_some(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    // The input option's Enter and Esc, relayed to this render.
    let mut input_submitted = hooks.use_state(|| None::<String>);
    let mut input_cancelled = hooks.use_state(|| false);
    // Closing the debug view mounts CC's Select afresh: focus on the first
    // option, whose `onFocus` then runs.
    let mut debug_was_shown = hooks.use_ref(|| false);
    if debug_was_shown.get()
        && !debug_shown
        && let Some(first) = select_options.first()
    {
        state.navigation.focus_option(&first.value);
    }
    debug_was_shown.set(debug_shown);

    // CC `useShellPermissionFeedback.ts:118-132` `handleFocus`.
    if let Some(value) = state.navigation.take_focus_change() {
        let mut next = feedback_state.read().clone();
        sync_feedback_text(&mut next, &accept_feedback.read(), &reject_feedback.read());
        handle_shell_focus(&mut next, &value);
        feedback_state.set(next);
    }
    // CC `handleInputModeToggle`.
    if let Some(value) = events.take_input_mode_toggle() {
        let mut next = feedback_state.read().clone();
        sync_feedback_text(&mut next, &accept_feedback.read(), &reject_feedback.read());
        handle_shell_input_mode_toggle(&mut next, &value);
        feedback_state.set(next);
    }
    let submitted = input_submitted.read().clone();
    if submitted.is_some() {
        input_submitted.set(None);
    }
    let accepted = events.take_accepted().or(submitted).and_then(|value| {
        options
            .iter()
            .find(|option| option.value.as_str() == value)
            .map(|option| option.value)
    });
    let cancelled = events.take_cancelled() || input_cancelled.get();
    if input_cancelled.get() {
        input_cancelled.set(false);
    }
    if let Some(value) = accepted {
        let mut selection = BashPermissionSelection::new(value);
        selection.accept_feedback = trimmed_option(Some(&accept_feedback.read()));
        selection.reject_feedback = trimmed_option(Some(&reject_feedback.read()));
        selection.editable_prefix = props
            .editable_prefix
            .as_ref()
            .map(|_| editable_prefix_value.read().clone());
        selection.classifier_description = props
            .classifier_description
            .as_ref()
            .map(|_| classifier_description_value.read().clone());
        // CC `case 'no': handleReject(rejectFeedback.trim())` — without
        // feedback it counts as an escape (`useShellPermissionFeedback.ts:87-98`).
        if value == BashToolUseOptionValue::No
            && handle_shell_reject(
                selection.reject_feedback.as_deref(),
                props.explainer_visible,
            )
            .escape_without_feedback
            && let Some(store) = app_store.as_ref()
        {
            count_shell_permission_escape(store);
        }
        // CC `handleReject` (`useShellPermissionFeedback.ts:108-115`) calls
        // `onReject()` after `toolUseConfirm.onReject(...)`, whose promise
        // lets the turn go on only once this handler has returned. The
        // answer here wakes the turn's thread at once, so `on_reject` goes
        // first: the queue is popped before the turn can read it, as in CC.
        if value == BashToolUseOptionValue::No {
            (props.on_reject)(());
        }
        (props.on_select)(selection);
    } else if cancelled {
        // CC `onCancel={() => handleReject()}`: no feedback, whatever was
        // typed, and an escape.
        if let Some(store) = app_store.as_ref() {
            count_shell_permission_escape(store);
        }
        (props.on_reject)(());
        (props.on_select)(BashPermissionSelection::new(BashToolUseOptionValue::No));
    }

    let navigation = state.navigation.snapshot();
    let focused = navigation.focused_index().unwrap_or(0);
    let command_display = render_tool_use_message(
        &command,
        crate::components::messages::user_tool_result_message::utils::ToolRenderOptions {
            verbose: true,
            ..Default::default()
        },
    );
    let description_to_show = if props.explainer_visible {
        None
    } else {
        request
            .description
            .trim()
            .is_empty()
            .then(|| input_description.clone())
            .unwrap_or_else(|| Some(request.description.clone()))
            .filter(|description| !description.trim().is_empty())
    };
    let show_tab_to_amend = options
        .get(focused)
        .is_some_and(|option| match option.value {
            BashToolUseOptionValue::Yes => !yes_input_mode,
            BashToolUseOptionValue::No => !no_input_mode,
            _ => false,
        });
    let mut footer_parts = vec!["Esc to cancel".to_string()];
    if show_tab_to_amend {
        footer_parts.push("Tab to amend".to_string());
    }
    if let Some(explainer_hint) =
        permission_explainer_footer_hint(props.explainer_enabled, props.explainer_visible)
    {
        footer_parts.push(explainer_hint);
    }
    let footer_text = footer_parts.join(" · ");

    if show_permission_debug.get() {
        return element! {
            PermissionDialog(
                title: title.clone(),
                subtitle: subtitle.clone(),
                worker_badge: props.worker_badge.clone(),
            ) {
                View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                    Text(content: command_display.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
                    #(description_to_show.clone().map(|description| element! {
                        Text(content: description, color: theme.inactive, wrap: TextWrap::Wrap)
                    }))
                    PermissionExplainerContent(
                        visible: props.explainer_visible,
                        load_state: props.explainer_load_state.clone(),
                    )
                }
                PermissionDecisionDebugInfo(
                    runtime_permission_result: props.runtime_permission_result.clone(),
                    tool_name: Some("Bash".to_string()),
                )
                #(props.debug_option_enabled.then(|| element! {
                    View(justify_content: JustifyContent::FLEX_END, margin_top: 1u32) {
                        Text(content: "Ctrl-D to hide debug info".to_string(), color: theme.inactive)
                    }
                }))
            }
        }
        .into_any();
    }

    element! {
        PermissionDialog(
            title: title,
            subtitle: subtitle,
            worker_badge: props.worker_badge.clone(),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                Text(content: command_display, color: if props.explainer_visible { theme.inactive } else { theme.inactive }, wrap: TextWrap::Wrap)
                #(description_to_show.map(|description| element! {
                    Text(content: description, color: theme.inactive, wrap: TextWrap::Wrap)
                }))
                PermissionExplainerContent(
                    visible: props.explainer_visible,
                    load_state: props.explainer_load_state.clone(),
                )
            }
            View(flex_direction: FlexDirection::Column) {
                // Maps to: CC `BashPermissionRequest.tsx:548-551` — mounted
                // inside the same `flexDirection="column"` Box, immediately
                // before the `destructiveWarning` block.
                PermissionRuleExplanation(
                    decision_reason: request.decision_reason.clone(),
                    tool_type: PermissionRuleToolType::Command,
                    permission_mode: request.mode,
                )
                #(props.destructive_warning.as_ref().filter(|warning| !warning.trim().is_empty()).map(|warning| element! {
                    View(margin_bottom: 1u32) {
                        Text(content: warning.clone(), color: theme.warning, dim: classifier_auto_approved, wrap: TextWrap::Wrap)
                    }
                }))
                Text(content: "Do you want to proceed?".to_string(), dim: classifier_auto_approved, wrap: TextWrap::Wrap)
                Select(
                    options: select_options,
                    inline_descriptions: true,
                    focused_index: focused,
                    visible_from_index: navigation.visible_from_index,
                    visible_option_count: navigation.visible_option_count,
                    selected_value: state.committed_value(),
                    layout: SelectLayout::Compact,
                    is_disabled: classifier_auto_approved,
                    on_input_change: Handler::from(move |(key, text): (String, String)| {
                        let (mut accept_feedback, mut reject_feedback, mut editable_prefix_value, mut classifier_description_value) =
                            (accept_feedback, reject_feedback, editable_prefix_value, classifier_description_value);
                        match key.as_str() {
                            "yes" => accept_feedback.set(text),
                            "no" => reject_feedback.set(text),
                            "yes-classifier-reviewed" => classifier_description_value.set(text),
                            _ => editable_prefix_value.set(text),
                        }
                    }),
                    on_input_submit: Handler::from(move |(key, _text): (String, String)| {
                        let mut input_submitted = input_submitted;
                        input_submitted.set(Some(key));
                    }),
                    on_cancel: Handler::from(move |()| {
                        let mut input_cancelled = input_cancelled;
                        input_cancelled.set(true);
                    }),
                )
            }
            View(justify_content: JustifyContent::SPACE_BETWEEN, margin_top: 1u32) {
                Text(
                    content: footer_text,
                    color: theme.inactive,
                    wrap: TextWrap::NoWrap,
                )
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{
        PermissionBehavior, PermissionMode, PermissionRuleSource, PermissionRuleValue,
        PermissionUpdate, PermissionUpdateDestination,
    };
    use crate::utils::permissions::permission_explainer::{PermissionExplanation, RiskLevel};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn ctrl_key(code: KeyCode) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, code);
        event.modifiers = KeyModifiers::CONTROL;
        TerminalEvent::Key(event)
    }

    fn bash_request(command: &str, description: &str) -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Bash".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: description.to_string(),
            message: String::new(),
            input_summary: command.to_string(),
            input: serde_json::json!({ "command": command, "description": description }),
            call_input: None,
            rule: PermissionRuleValue::new("Bash", Some(command.to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn render_bash(props: BashPermissionRequestProps<'static>) -> String {
        render_bash_in(
            crate::state::store::AppStore::new(Default::default(), None),
            props,
        )
    }

    /// `render_bash` over `store`, whose permission context the request and
    /// its debug info read (CC `BashPermissionRequest.tsx:144`,
    /// `PermissionDecisionDebugInfo.tsx:262`).
    fn render_bash_in(
        store: crate::state::store::AppStore,
        props: BashPermissionRequestProps<'static>,
    ) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(store)) {
                    BashPermissionRequest(
                        request: props.request,
                        worker_badge: props.worker_badge,
                        suggestions: props.suggestions,
                        runtime_permission_result: props.runtime_permission_result,
                        debug_option_enabled: props.debug_option_enabled,
                        sandboxing_enabled: props.sandboxing_enabled,
                        is_sandboxed: props.is_sandboxed,
                        classifier_status: props.classifier_status,
                        destructive_warning: props.destructive_warning,
                        explainer_visible: props.explainer_visible,
                        explainer_enabled: props.explainer_enabled,
                        explainer_load_state: props.explainer_load_state,
                        editable_prefix: props.editable_prefix,
                        editable_prefix_input_enabled: props.editable_prefix_input_enabled,
                        classifier_review_options_enabled: props.classifier_review_options_enabled,
                        classifier_description: props.classifier_description,
                        initial_classifier_description_empty: props.initial_classifier_description_empty,
                        yes_input_mode: props.yes_input_mode,
                        no_input_mode: props.no_input_mode,
                        current_cwd: props.current_cwd,
                    )
                }
            }
        }
        .render(Some(120))
        .to_string()
    }

    #[test]
    fn bash_permission_helpers_extract_command_title_and_classifier_subtitle() {
        let request = bash_request("cargo test", "Run tests");
        assert_eq!(bash_command_from_request(&request), "cargo test");
        assert_eq!(
            bash_description_from_request(&request).as_deref(),
            Some("Run tests")
        );
        assert_eq!(
            bash_permission_title(true, false),
            "Bash command (unsandboxed)"
        );
        assert_eq!(bash_permission_title(true, true), "Bash command");
        assert_eq!(
            bash_classifier_subtitle(&BashClassifierStatus::AutoApproved {
                matched_rule: Some("cargo:*".to_string())
            })
            .as_deref(),
            Some("✔ Auto-approved · matched \"cargo:*\"")
        );
        assert_eq!(
            bash_classifier_subtitle(&BashClassifierStatus::Checking).as_deref(),
            Some(BASH_PERMISSION_CHECKING_TEXT)
        );
        assert_eq!(
            bash_tool_use_option_to_prompt_choice(BashToolUseOptionValue::Yes),
            PermissionPromptChoice::AllowOnce
        );
        assert_eq!(
            bash_tool_use_option_to_prompt_choice(BashToolUseOptionValue::YesPrefixEdited),
            PermissionPromptChoice::AlwaysAllow
        );
        assert_eq!(
            bash_tool_use_option_to_prompt_choice(BashToolUseOptionValue::No),
            PermissionPromptChoice::Deny
        );
    }

    /// CC's "don't ask again" label names `getOriginalCwd()`
    /// (`shellPermissionHelpers.tsx:170`), not the cwd after a main-thread
    /// `cd` and not the process cwd.
    #[cfg(unix)]
    #[test]
    fn bash_permission_request_matches_official_original_cwd_in_suggestion_label() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/sub");
        let text = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("cargo test --all", "Run the test suite")),
            suggestions: vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "Bash",
                    Some("cargo:*".to_string()),
                )],
            }],
            ..BashPermissionRequestProps::default()
        });

        assert!(
            text.contains("Yes, and don't ask again for cargo commands in /projects/original")
                && !text.contains("commands in /projects/original/sub"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn bash_permission_request_renders_official_dialog_copy_options_and_footer() {
        let text = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("cargo test --all", "Run the test suite")),
            worker_badge: Some(WorkerBadgeProps {
                name: "builder".to_string(),
                color: None,
            }),
            current_cwd: Some("/repo".to_string()),
            suggestions: vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "Bash",
                    Some("cargo:*".to_string()),
                )],
            }],
            ..BashPermissionRequestProps::default()
        });

        assert!(text.contains("Bash command"), "canvas=\n{text}");
        assert!(text.contains("· @builder"), "canvas=\n{text}");
        assert!(text.contains("cargo test --all"), "canvas=\n{text}");
        assert!(text.contains("Run the test suite"), "canvas=\n{text}");
        assert!(text.contains("Do you want to proceed?"), "canvas=\n{text}");
        assert!(text.contains("Yes"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don't ask again for cargo commands in /repo"),
            "canvas=\n{text}"
        );
        assert!(text.contains("No"), "canvas=\n{text}");
        assert!(
            text.contains("Esc to cancel · Tab to amend"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter to confirm · Esc to cancel"),
            "BashPermissionRequest uses PermissionDialog, not generic Dialog input guide; canvas=\n{text}"
        );
    }

    #[test]
    fn bash_permission_request_renders_explainer_content_and_footer_hint() {
        let text = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("git status", "Check repo state")),
            explainer_visible: true,
            explainer_enabled: true,
            explainer_load_state: PermissionExplanationLoadState::Ready(PermissionExplanation {
                risk_level: RiskLevel::Low,
                explanation: "Shows changed files.".to_string(),
                reasoning: "I need to inspect the repository status.".to_string(),
                risk: "No files are modified".to_string(),
            }),
            ..BashPermissionRequestProps::default()
        });

        assert!(text.contains("git status"), "canvas=\n{text}");
        assert!(
            !text.contains("Check repo state"),
            "official hides the request description when explainer is visible; canvas=\n{text}"
        );
        assert!(text.contains("Shows changed files."), "canvas=\n{text}");
        assert!(
            text.contains("I need to inspect the repository status."),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Low risk: No files are modified"),
            "canvas=\n{text}"
        );
        assert!(text.contains("ctrl+e to hide"), "canvas=\n{text}");
    }

    #[test]
    fn bash_permission_request_renders_unsandboxed_warning_classifier_and_destructive_copy() {
        let text = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("rm -rf target", "Remove build output")),
            sandboxing_enabled: true,
            is_sandboxed: false,
            classifier_status: BashClassifierStatus::RequiresManualApproval,
            destructive_warning: Some("This command may be destructive".to_string()),
            ..BashPermissionRequestProps::default()
        });

        assert!(
            text.contains("Bash command (unsandboxed)"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Requires manual approval"), "canvas=\n{text}");
        assert!(
            text.contains("This command may be destructive"),
            "canvas=\n{text}"
        );
    }

    /// Maps to: CC `BashPermissionRequest.tsx:547-565` — `<PermissionRuleExplanation
    /// permissionResult={toolUseConfirm.permissionResult} toolType="command" />`
    /// is the first child of the `flexDirection="column"` Box, immediately before
    /// the `destructiveWarning` block. Its `toolType` is `"command"`
    /// (`:550`), and `PermissionRuleExplanation.tsx:95-97` renders nothing when
    /// `stringsForDecisionReason` returns null.
    #[test]
    fn bash_permission_request_matches_official_rule_explanation_mount() {
        let mut request = bash_request("npm publish", "Publish the package");
        request.decision_reason = Some(
            crate::utils::permissions::permission_result::PermissionDecisionReason::Rule {
                rule: crate::types::permissions::PermissionRule {
                    source: PermissionRuleSource::LocalSettings,
                    rule_behavior: PermissionBehavior::Ask,
                    rule_value: PermissionRuleValue::new("Bash", Some("npm publish:*".to_string())),
                },
            },
        );

        let with_reason = render_bash(BashPermissionRequestProps {
            request: Some(request),
            destructive_warning: Some("This command may be destructive".to_string()),
            ..BashPermissionRequestProps::default()
        });

        assert!(
            with_reason
                .contains("Permission rule Bash(npm publish:*) requires confirmation for this"),
            "canvas=\n{with_reason}"
        );
        assert!(
            with_reason.contains("command."),
            "toolType is \"command\" at CC :550; canvas=\n{with_reason}"
        );
        assert!(
            with_reason.contains("/permissions to update rules"),
            "canvas=\n{with_reason}"
        );
        // CC :548-551 sits ABOVE the :552-565 destructiveWarning block.
        let explanation_at = with_reason
            .find("Permission rule Bash(npm publish:*)")
            .expect("explanation rendered");
        let warning_at = with_reason
            .find("This command may be destructive")
            .expect("destructive warning rendered");
        assert!(
            explanation_at < warning_at,
            "explanation must precede the destructive warning; canvas=\n{with_reason}"
        );

        let without_reason = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("npm publish", "Publish the package")),
            ..BashPermissionRequestProps::default()
        });
        assert!(
            !without_reason.contains("Permission rule"),
            "canvas=\n{without_reason}"
        );
        assert!(
            !without_reason.contains("/permissions to update rules"),
            "canvas=\n{without_reason}"
        );
    }

    #[test]
    fn bash_permission_response_preserves_explicit_empty_official_updates() {
        let request = bash_request("cargo test", "Run tests");
        let response = bash_tool_use_option_to_prompt_response(
            BashToolUseOptionValue::YesApplySuggestions,
            &request,
            &[],
            Some("cargo test"),
        );
        assert_eq!(response.choice, PermissionPromptChoice::AlwaysAllow);
        assert!(response.permission_updates.is_empty());
        assert!(response.permission_updates_explicit);

        let prefix_response = bash_tool_use_option_to_prompt_response(
            BashToolUseOptionValue::YesPrefixEdited,
            &request,
            &[PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![request.rule.clone()],
            }],
            Some("   "),
        );
        assert!(prefix_response.permission_updates.is_empty());
        assert!(prefix_response.permission_updates_explicit);

        let mut accept_selection = BashPermissionSelection::new(BashToolUseOptionValue::Yes);
        accept_selection.accept_feedback = Some("  continue with tests  ".to_string());
        let accept_response =
            bash_tool_use_selection_to_prompt_response(&accept_selection, &request, &[]);
        assert_eq!(accept_response.choice, PermissionPromptChoice::AllowOnce);
        assert_eq!(
            accept_response.feedback.as_deref(),
            Some("continue with tests")
        );
        assert!(accept_response.permission_updates_explicit);

        let mut reject_selection = BashPermissionSelection::new(BashToolUseOptionValue::No);
        reject_selection.reject_feedback = Some("  use cargo check instead  ".to_string());
        let reject_response =
            bash_tool_use_selection_to_prompt_response(&reject_selection, &request, &[]);
        assert_eq!(reject_response.choice, PermissionPromptChoice::Deny);
        assert_eq!(
            reject_response.feedback.as_deref(),
            Some("use cargo check instead")
        );
    }

    #[test]
    fn bash_permission_request_enter_and_escape_dispatch_official_option_values() {
        let selected = Arc::new(Mutex::new(Vec::new()));
        let selected_for_handler = Arc::clone(&selected);

        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ContextProvider(value: Context::owned(
                        crate::state::store::AppStore::new(Default::default(), None)
                    )) {
                        BashPermissionRequest(
                            request: Some(bash_request("cargo test", "Run tests")),
                            on_select: move |value| {
                                selected_for_handler.lock().expect("selected mutex").push(value);
                            },
                        )
                    }
                }
            }
        };
        play_keys(
            app.into_any(),
            (120, 30),
            KeyBatch::each(vec![
                key(KeyCode::Down),
                key(KeyCode::Enter),
                key(KeyCode::Esc),
            ]),
        );

        // With no suggestions the options are Yes and No: Down reaches No,
        // Enter dispatches it, Esc dispatches it again; the dialog stays
        // mounted here, where a parent would close it on the first.
        assert_eq!(
            selected
                .lock()
                .expect("selected mutex")
                .iter()
                .map(|selection| selection.value)
                .collect::<Vec<_>>(),
            vec![BashToolUseOptionValue::No, BashToolUseOptionValue::No]
        );
    }

    fn cargo_suggestions() -> Vec<PermissionUpdate> {
        vec![PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::LocalSettings,
            behavior: PermissionBehavior::Allow,
            rules: vec![PermissionRuleValue::new(
                "Bash",
                Some("cargo:*".to_string()),
            )],
        }]
    }

    /// The store's active overlays.
    #[component]
    fn OverlayProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let overlays = crate::state::app_state::use_app_state(&mut hooks, |state| {
            let mut overlays = state.active_overlays.iter().cloned().collect::<Vec<_>>();
            overlays.sort();
            overlays.join(",")
        });
        element! { Text(content: format!("overlays=[{overlays}]")) }
    }

    #[derive(Default, Props)]
    struct BashSelectHarnessProps {
        /// The dispatcher's editable prefix for a simple command
        /// (`permission_request.rs`), which makes option 2 an input.
        editable_prefix: Option<String>,
    }

    /// Shows what `on_select` received, the store's escape count and its
    /// overlays, so a test can wait for the frame that carries them.
    #[component]
    fn BashSelectHarness(
        props: &BashSelectHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let mut result = hooks.use_state(|| None::<BashPermissionSelection>);
        let shown = result.read().as_ref().map(|selection| {
            format!(
                "selected={} accept={:?} reject={:?} prefix={:?} escapes={}",
                selection.value.as_str(),
                selection.accept_feedback,
                selection.reject_feedback,
                selection.editable_prefix,
                store.get().attribution.escape_count,
            )
        });
        let editable_prefix = props.editable_prefix.clone();
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            BashPermissionRequest(
                                request: Some(bash_request("cargo test --all", "Run the test suite")),
                                suggestions: cargo_suggestions(),
                                editable_prefix_input_enabled: editable_prefix.is_some(),
                                editable_prefix: editable_prefix,
                                current_cwd: Some("/repo".to_string()),
                                on_select: move |selection| result.set(Some(selection)),
                            )
                            OverlayProbe
                            #(shown.map(|text| element! { Text(content: text) }))
                        }
                    }
                }
            }
        }
    }

    /// Sends each key once the previous step's frame has shown what it
    /// waits for, and returns the last frame. Every step is a visible change.
    fn drive_bash(steps: Vec<(TerminalEvent, &'static str)>) -> String {
        drive_bash_with(None, steps)
    }

    fn drive_bash_with(
        editable_prefix: Option<&str>,
        steps: Vec<(TerminalEvent, &'static str)>,
    ) -> String {
        let editable_prefix = editable_prefix.map(str::to_string);
        let (keys, events) = futures::channel::mpsc::unbounded();
        futures::executor::block_on(async move {
            let mut app = element!(BashSelectHarness(editable_prefix: editable_prefix));
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 30),
            ));
            let mut last = String::new();
            while !last.contains("Do you want to proceed?") {
                last = frames.next().await.expect("a frame").to_string();
            }
            for (key, wanted) in steps {
                keys.unbounded_send(key).expect("send the key");
                while !last.contains(wanted) {
                    last = frames.next().await.expect("a frame").to_string();
                }
            }
            last
        })
    }

    fn typed(text: &str, wanted: &'static str) -> Vec<(TerminalEvent, &'static str)> {
        let count = text.chars().count();
        text.chars()
            .enumerate()
            .map(|(index, ch)| {
                (
                    key(KeyCode::Char(ch)),
                    if index + 1 == count { wanted } else { "" },
                )
            })
            .collect()
    }

    /// CC `BashPermissionRequest.tsx:574`: the options are the shared
    /// Select's, numbered (`hideIndexes` defaults to false; UI-025).
    #[test]
    fn bash_permission_options_are_numbered_like_the_shared_select() {
        let text = render_bash(BashPermissionRequestProps {
            request: Some(bash_request("cargo test --all", "Run the test suite")),
            current_cwd: Some("/repo".to_string()),
            suggestions: cargo_suggestions(),
            ..BashPermissionRequestProps::default()
        });
        let rows = text.lines().map(str::trim_end).collect::<Vec<_>>();
        assert!(rows.contains(&" ❯ 1. Yes"), "canvas=\n{text}");
        assert!(
            rows.contains(&"   2. Yes, and don't ask again for cargo commands in /repo"),
            "canvas=\n{text}"
        );
        assert!(rows.contains(&"   3. No"), "canvas=\n{text}");
    }

    /// A digit picks its option; "No" without feedback counts as an escape
    /// (CC `case 'no': handleReject(rejectFeedback.trim())`, `useShellPermissionFeedback.ts:87-98`).
    #[test]
    fn a_digit_picks_its_option() {
        let last = drive_bash(vec![(key(KeyCode::Char('3')), "selected=")]);
        assert!(
            last.contains("selected=no accept=None reject=None prefix=None escapes=1"),
            "frame=\n{last}"
        );
    }

    /// Tab on "Yes" opens its feedback input (CC `handleInputModeToggle`);
    /// Enter answers yes with what was typed.
    #[test]
    fn tab_amends_yes_with_feedback() {
        let mut steps = vec![(key(KeyCode::Tab), "and tell Claude what to do next")];
        steps.extend(typed("ok", "Yes, ok"));
        steps.push((key(KeyCode::Enter), "selected="));
        let last = drive_bash(steps);
        assert!(
            last.contains("selected=yes accept=Some(\"ok\") reject=None prefix=None escapes=0"),
            "frame=\n{last}"
        );
    }

    /// "No" with typed feedback carries it and is no escape.
    #[test]
    fn no_with_feedback_carries_it() {
        let mut steps = vec![
            (key(KeyCode::Down), "❯ 2."),
            (key(KeyCode::Down), "❯ 3."),
            (key(KeyCode::Tab), "and tell Claude what to do differently"),
        ];
        steps.extend(typed("use make", "No, use make"));
        steps.push((key(KeyCode::Enter), "selected="));
        let last = drive_bash(steps);
        assert!(
            last.contains(
                "selected=no accept=None reject=Some(\"use make\") prefix=None escapes=0"
            ),
            "frame=\n{last}"
        );
    }

    /// Esc is CC's `onCancel={() => handleReject()}`: no, without feedback,
    /// and an escape.
    #[test]
    fn escape_rejects_without_feedback_and_counts() {
        let last = drive_bash(vec![(key(KeyCode::Esc), "selected=")]);
        assert!(
            last.contains("selected=no accept=None reject=None prefix=None escapes=1"),
            "frame=\n{last}"
        );
    }

    /// Esc inside the open "No" input is the same `onCancel`: what was typed
    /// is dropped.
    #[test]
    fn escape_in_the_no_input_drops_what_was_typed() {
        let mut steps = vec![
            (key(KeyCode::Down), "❯ 2."),
            (key(KeyCode::Down), "❯ 3."),
            (key(KeyCode::Tab), "and tell Claude what to do differently"),
        ];
        steps.extend(typed("use make", "No, use make"));
        steps.push((key(KeyCode::Esc), "selected="));
        let last = drive_bash(steps);
        assert!(
            last.contains("selected=no accept=None reject=None prefix=None escapes=1"),
            "frame=\n{last}"
        );
    }

    /// CC's Select registers the `select` overlay while it can cancel
    /// (`use-select-input.ts:99-101`), which keeps the REPL's `chat:cancel`
    /// off Esc during a turn. The dialog used to register none.
    #[test]
    fn the_dialog_registers_the_select_overlay() {
        let last = drive_bash(vec![]);
        assert!(last.contains("overlays=[select]"), "frame=\n{last}");
    }

    /// CC mounts the Select only outside the debug view (`:533-545`): there
    /// no key reaches the options and the overlay is gone; closing it brings
    /// both back.
    #[test]
    fn the_debug_view_takes_the_options_away() {
        // The debug view here has no runtime decision to show; the overlay
        // probe marks it.
        let last = drive_bash(vec![
            (ctrl_key(KeyCode::Char('d')), "overlays=[]"),
            (key(KeyCode::Char('1')), ""),
            (ctrl_key(KeyCode::Char('d')), "❯ 1. Yes"),
        ]);
        assert!(!last.contains("selected="), "frame=\n{last}");
        assert!(last.contains("overlays=[select]"), "frame=\n{last}");
    }

    /// The dispatcher's simple-command layout: option 2 is the editable
    /// prefix input (`bashToolUseOptions.tsx:107-118`). A digit submits it as
    /// prefilled; an edit before Enter is what is saved.
    #[test]
    fn the_editable_prefix_option_submits_its_value() {
        let last = drive_bash_with(
            Some("cargo test:*"),
            vec![(key(KeyCode::Char('2')), "selected=")],
        );
        assert!(
            last.contains(
                "selected=yes-prefix-edited accept=None reject=None prefix=Some(\"cargo test:*\")"
            ),
            "frame=\n{last}"
        );

        let mut steps = vec![(key(KeyCode::Down), "❯ 2.")];
        steps.extend(typed("x", "cargo test:*x"));
        steps.push((key(KeyCode::Enter), "selected="));
        let last = drive_bash_with(Some("cargo test:*"), steps);
        assert!(
            last.contains(
                "selected=yes-prefix-edited accept=None reject=None prefix=Some(\"cargo test:*x\")"
            ),
            "frame=\n{last}"
        );
    }

    #[test]
    fn bash_permission_debug_action_shows_runtime_decision() {
        use crate::utils::permissions::permission_result::{
            PermissionDecision as RuntimeDecision, PermissionDecisionReason,
        };
        let result = RuntimeDecision::Ask {
            message: "manual confirmation".to_string(),
            updated_input: None,
            decision_reason: Some(PermissionDecisionReason::Other {
                reason: "command needs review".to_string(),
            }),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };

        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(
                    crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                )) {
                    ContextProvider(value: Context::owned(
                        crate::state::store::AppStore::new(Default::default(), None)
                    )) {
                        BashPermissionRequest(
                            request: Some(bash_request("cargo test", "Run tests")),
                            runtime_permission_result: Some(result),
                            debug_option_enabled: true,
                        )
                    }
                }
            }
        };
        let played = play_keys(
            app.into_any(),
            (120, 30),
            KeyBatch::each(vec![ctrl_key(KeyCode::Char('d'))]),
        );
        let text = &played.frames.last().expect("debug canvas").to_string();
        assert!(text.contains("Behavior ask"), "canvas=\n{text}");
        assert!(text.contains("manual confirmation"), "canvas=\n{text}");
        assert!(text.contains("command needs review"), "canvas=\n{text}");
        assert!(
            text.contains("Ctrl-D to hide debug info"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("Do you want to proceed?"), "canvas=\n{text}");
    }
}
