//! Maps to: CC
//! `components/permissions/PowerShellPermissionRequest/PowerShellPermissionRequest.tsx`.
//!
//! The dialog derives what CC's does from the row — the destructive warning,
//! the editable prefix's initial value, the suggestions — and answers the row
//! itself (`onSelect`, `:152-242`). The effect that refines the prefix from
//! the AST (`:86-107`, `utils/powershell/static_prefix.rs`) is not mounted
//! yet, so the prefix stays at its initial value; the debug-info toggle and
//! the input modes are props.

pub mod powershell_tool_use_options;

use self::powershell_tool_use_options::{
    PowerShellPermissionOption, PowerShellToolUseOptionValue, PowerShellToolUseOptionsInput,
    powershell_tool_use_options,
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
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::types::message::Message;
use crate::types::permissions::{
    PermissionBehavior, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

#[derive(Default, Props)]
pub struct PowerShellPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    pub debug_option_enabled: bool,
    pub explainer_visible: bool,
    pub explainer_load_state: PermissionExplanationLoadState,
    pub messages: Arc<Vec<Message>>,
    pub yes_input_mode: bool,
    pub no_input_mode: bool,
    pub current_cwd: Option<String>,
    /// The row's answer: CC `toolUseConfirm.onAllow(...)` / `.onReject(...)`.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerShellPermissionSelection {
    pub value: PowerShellToolUseOptionValue,
    pub accept_feedback: Option<String>,
    pub reject_feedback: Option<String>,
    pub editable_prefix: Option<String>,
}

impl PowerShellPermissionSelection {
    pub fn new(value: PowerShellToolUseOptionValue) -> Self {
        Self {
            value,
            accept_feedback: None,
            reject_feedback: None,
            editable_prefix: None,
        }
    }
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "PowerShell".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("PowerShell", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

/// Maps to: CC `PowerShellPermissionRequest.tsx:35-37`
/// `const { command, description } = PowerShellTool.inputSchema.parse(toolUseConfirm.input)`.
///
/// Same shape as the Bash dialog: CC destructures the parsed input with no
/// fallback. The removed `request.input_summary` fallback substituted the
/// permission-rule-content projection for a display string.
pub fn powershell_command_from_request(request: &PermissionRequestData) -> String {
    request
        .input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Maps to: CC optional `description` from `PowerShellTool.inputSchema`.
pub fn powershell_description_from_request(request: &PermissionRequestData) -> Option<String> {
    request
        .input
        .get("description")
        .and_then(serde_json::Value::as_str)
        .filter(|description| !description.trim().is_empty())
        .map(str::to_string)
}

/// Maps to: CC `onSelect(...)` branches: yes allows once, persistent yes
/// variants add allow rules/descriptions, and no rejects.
pub fn powershell_tool_use_option_to_prompt_choice(
    value: PowerShellToolUseOptionValue,
) -> PermissionPromptChoice {
    match value {
        PowerShellToolUseOptionValue::Yes => PermissionPromptChoice::AllowOnce,
        PowerShellToolUseOptionValue::YesApplySuggestions
        | PowerShellToolUseOptionValue::YesPrefixEdited => PermissionPromptChoice::AlwaysAllow,
        PowerShellToolUseOptionValue::No => PermissionPromptChoice::Deny,
    }
}

/// CC `feedback.trim()`, JavaScript's whitespace set.
fn trimmed_option(value: Option<&str>) -> Option<String> {
    value
        .map(JsTrim::js_trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Maps to CC `PowerShellPermissionRequest.tsx#onSelect` calling
/// `toolUseConfirm.onAllow(toolUseConfirm.input, permissionUpdates, feedback)`
/// or `toolUseConfirm.onReject(feedback)`.
pub fn powershell_tool_use_selection_to_prompt_response(
    selection: &PowerShellPermissionSelection,
    request: &PermissionRequestData,
    suggestions: &[PermissionUpdate],
) -> PermissionPromptResponse {
    let choice = powershell_tool_use_option_to_prompt_choice(selection.value);
    let mut response = PermissionPromptResponse::new(choice);
    match selection.value {
        PowerShellToolUseOptionValue::Yes => {
            response = response.with_permission_updates(Vec::new());
            if let Some(feedback) = trimmed_option(selection.accept_feedback.as_deref()) {
                response = response.with_feedback(feedback);
            }
        }
        PowerShellToolUseOptionValue::YesApplySuggestions => {
            response = response.with_permission_updates(suggestions.to_vec());
        }
        PowerShellToolUseOptionValue::YesPrefixEdited => {
            response = response.with_permission_updates(
                selection
                    .editable_prefix
                    .as_deref()
                    .map(JsTrim::js_trim)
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
        PowerShellToolUseOptionValue::No => {
            if let Some(feedback) = trimmed_option(selection.reject_feedback.as_deref()) {
                response = response.with_feedback(feedback);
            }
        }
    }
    response
}

/// Backwards-compatible value adapter for tests and callers that do not collect
/// shell feedback yet.
pub fn powershell_tool_use_option_to_prompt_response(
    value: PowerShellToolUseOptionValue,
    request: &PermissionRequestData,
    suggestions: &[PermissionUpdate],
    editable_prefix: Option<&str>,
) -> PermissionPromptResponse {
    let mut selection = PowerShellPermissionSelection::new(value);
    selection.editable_prefix = editable_prefix.map(str::to_string);
    powershell_tool_use_selection_to_prompt_response(&selection, request, suggestions)
}

/// The directory the "don't ask again … commands in <dir>" label names: CC
/// `shellPermissionHelpers.tsx:170` reads `getOriginalCwd()`.
fn current_cwd(props: &PowerShellPermissionRequestProps) -> String {
    props.current_cwd.clone().unwrap_or_else(|| {
        crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string()
    })
}

fn build_options(
    props: &PowerShellPermissionRequestProps,
    suggestions: Vec<PermissionUpdate>,
    yes_input_mode: bool,
    no_input_mode: bool,
    editable_prefix: Option<String>,
) -> Vec<PowerShellPermissionOption> {
    powershell_tool_use_options(PowerShellToolUseOptionsInput {
        suggestions,
        yes_input_mode,
        no_input_mode,
        editable_prefix,
        current_cwd: current_cwd(props),
    })
}

/// Maps to: CC `PowerShellPermissionRequest.tsx:65-70`: the
/// `tengu_destructive_command_warning` gate over the PowerShell pattern table
/// (`tools/PowerShellTool/destructiveCommandWarning.ts`), not Bash's.
pub fn powershell_destructive_warning(command: &str) -> Option<String> {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::DestructiveCommandWarning,
    )
    .then(|| {
        crate::tools::powershell_tool::destructive_command_warning::get_destructive_command_warning(
            command,
        )
        .map(str::to_string)
    })
    .flatten()
}

/// Maps to: CC `PowerShellPermissionRequest.tsx:83-85`: the editable prefix
/// starts as the command itself, or as nothing for a multiline command (whose
/// "don't ask again" option `powershellToolUseOptions` then hides).
pub fn powershell_initial_editable_prefix(command: &str) -> Option<String> {
    (!command.contains('\n')).then(|| command.to_string())
}

fn sync_feedback_text(
    state: &mut ShellPermissionFeedbackState,
    accept_feedback: &str,
    reject_feedback: &str,
) {
    state.accept_feedback = accept_feedback.to_string();
    state.reject_feedback = reject_feedback.to_string();
}

/// Maps to: CC `PowerShellPermissionRequest` render path.
#[component]
pub fn PowerShellPermissionRequest(
    props: &mut PowerShellPermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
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
    // CC `PowerShellPermissionRequest.tsx:119`.
    super::hooks::use_permission_request_logging(&mut hooks, &request.tool_use_id);
    // CC `usePermissionExplainerUI` reads `isPermissionExplainerEnabled()`
    // (`PermissionExplanation.tsx:101`), a config-only gate.
    let explainer_enabled =
        crate::utils::permissions::permission_explainer::is_permission_explainer_enabled(
            &crate::utils::config::load_global_config(),
        );
    let explanation = use_permission_explanation(
        &mut hooks,
        explainer_enabled,
        props.explainer_visible,
        props.explainer_load_state.clone(),
        request.tool_name.clone(),
        request.input.clone(),
        (!request.description.is_empty()).then(|| request.description.clone()),
        Arc::clone(&props.messages),
    );
    props.explainer_visible = explanation.visible();
    props.explainer_load_state = explanation.load_state();
    let command = powershell_command_from_request(&request);
    let input_description = powershell_description_from_request(&request);
    // CC `:65-70`, read in the render body.
    let destructive_warning = powershell_destructive_warning(&command);
    // CC `:124-127`: the permission result's suggestions.
    let suggestions = request.suggestions.clone();
    let app_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let mut feedback_state = hooks.use_state(ShellPermissionFeedbackState::default);
    let accept_feedback = hooks.use_state(String::new);
    let reject_feedback = hooks.use_state(String::new);
    // CC `:83-85`, then the user's edits.
    let editable_prefix_value = hooks.use_state(|| powershell_initial_editable_prefix(&command));

    let feedback_snapshot = feedback_state.read().clone();
    let yes_input_mode = props.yes_input_mode || feedback_snapshot.yes_input_mode;
    let no_input_mode = props.no_input_mode || feedback_snapshot.no_input_mode;
    let editable_prefix_for_options = editable_prefix_value.read().clone();
    let options = build_options(
        props,
        suggestions.clone(),
        yes_input_mode,
        no_input_mode,
        editable_prefix_for_options,
    );
    // CC `PowerShellPermissionRequest.tsx:286-293` `<Select options
    // inlineDescriptions onChange={onSelect} onCancel={() => handleReject()}
    // onFocus={handleFocus} onInputModeToggle={handleInputModeToggle}>`: the
    // shared Select owns the keys and registers the `select` overlay.
    // An input option starts from its `initialValue` (CC `select.tsx:231-239`);
    // what the user types comes back through `on_input_change`.
    let select_options = options
        .iter()
        .map(PowerShellPermissionOption::to_select_option)
        .collect::<Vec<_>>();
    // CC mounts the Select only outside the debug view (`:261-273`): there its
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
            is_disabled: debug_shown,
            has_on_cancel: !debug_shown,
            has_on_input_mode_toggle: true,
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    is_input: option.input.is_some(),
                    input_has_value: option
                        .input
                        .as_ref()
                        .is_some_and(|input| !input.value.js_trim().is_empty()),
                    // `powershellToolUseOptions.tsx`: every input option sets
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
        let mut selection = PowerShellPermissionSelection::new(value);
        selection.accept_feedback = trimmed_option(Some(&accept_feedback.read()));
        selection.reject_feedback = trimmed_option(Some(&reject_feedback.read()));
        selection.editable_prefix = editable_prefix_value.read().clone();
        // CC `case 'no': handleReject(rejectFeedback.trim())` — without
        // feedback it counts as an escape (`useShellPermissionFeedback.ts:87-98`).
        if value == PowerShellToolUseOptionValue::No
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
        if value == PowerShellToolUseOptionValue::No {
            (props.on_reject)(());
        }
        (props.on_select)(powershell_tool_use_selection_to_prompt_response(
            &selection,
            &request,
            &suggestions,
        ));
    } else if cancelled {
        // CC `onCancel={() => handleReject()}`: no, without feedback whatever
        // was typed, and an escape.
        if let Some(store) = app_store.as_ref() {
            count_shell_permission_escape(store);
        }
        (props.on_reject)(());
        (props.on_select)(powershell_tool_use_selection_to_prompt_response(
            &PowerShellPermissionSelection::new(PowerShellToolUseOptionValue::No),
            &request,
            &suggestions,
        ));
    }

    let navigation = state.navigation.snapshot();
    let focused = navigation.focused_index().unwrap_or(0);
    let command_display =
        crate::tools::powershell_tool::ui::render_tool_use_message(Some(&command), true)
            .unwrap_or_else(|| command.clone());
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
            PowerShellToolUseOptionValue::Yes => !yes_input_mode,
            PowerShellToolUseOptionValue::No => !no_input_mode,
            _ => false,
        });
    let mut footer_parts = vec!["Esc to cancel".to_string()];
    if show_tab_to_amend {
        footer_parts.push("Tab to amend".to_string());
    }
    if let Some(explainer_hint) =
        permission_explainer_footer_hint(explainer_enabled, props.explainer_visible)
    {
        footer_parts.push(explainer_hint);
    }
    let footer_text = footer_parts.join(" · ");

    if show_permission_debug.get() {
        return element! {
            PermissionDialog(
                title: "PowerShell command".to_string(),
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
                    // CC `:264` `permissionResult={toolUseConfirm.permissionResult}`.
                    runtime_permission_result: request.permission_result.clone(),
                    tool_name: Some("PowerShell".to_string()),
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
            title: "PowerShell command".to_string(),
            worker_badge: props.worker_badge.clone(),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                Text(content: command_display, color: theme.inactive, wrap: TextWrap::Wrap)
                #(description_to_show.map(|description| element! {
                    Text(content: description, color: theme.inactive, wrap: TextWrap::Wrap)
                }))
                PermissionExplainerContent(
                    visible: props.explainer_visible,
                    load_state: props.explainer_load_state.clone(),
                )
            }
            View(flex_direction: FlexDirection::Column) {
                // Maps to: CC `PowerShellPermissionRequest.tsx:276-279` —
                // mounted inside the same `flexDirection="column"` Box,
                // immediately before the `destructiveWarning` block.
                PermissionRuleExplanation(
                    decision_reason: request.decision_reason.clone(),
                    tool_type: PermissionRuleToolType::Command,
                    permission_mode: request.mode,
                )
                #(destructive_warning.as_ref().filter(|warning| !warning.trim().is_empty()).map(|warning| element! {
                    View(margin_bottom: 1u32) {
                        Text(content: warning.clone(), color: theme.warning, wrap: TextWrap::Wrap)
                    }
                }))
                Text(content: "Do you want to proceed?".to_string(), wrap: TextWrap::Wrap)
                Select(
                    options: select_options,
                    inline_descriptions: true,
                    focused_index: focused,
                    visible_from_index: navigation.visible_from_index,
                    visible_option_count: navigation.visible_option_count,
                    selected_value: state.committed_value(),
                    layout: SelectLayout::Compact,
                    on_input_change: Handler::from(move |(key, text): (String, String)| {
                        let (mut accept_feedback, mut reject_feedback, mut editable_prefix_value) =
                            (accept_feedback, reject_feedback, editable_prefix_value);
                        match key.as_str() {
                            "yes" => accept_feedback.set(text),
                            "no" => reject_feedback.set(text),
                            _ => editable_prefix_value.set(Some(text)),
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
        PermissionBehavior, PermissionMode, PermissionPromptChoice, PermissionRuleSource,
        PermissionRuleValue, PermissionUpdateDestination,
    };
    use crate::utils::permissions::permission_explainer::{PermissionExplanation, RiskLevel};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn powershell_request(command: &str, description: &str) -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "PowerShell".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: description.to_string(),
            message: String::new(),
            input_summary: command.to_string(),
            input: serde_json::json!({ "command": command, "description": description }),
            call_input: None,
            rule: PermissionRuleValue::new("PowerShell", Some(command.to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    /// `request` with the suggestion the PowerShell permission check makes
    /// for an exact command (`powershell_permissions.rs`), a local-settings
    /// allow rule for `rule`.
    fn with_suggestion(mut request: PermissionRequestData, rule: &str) -> PermissionRequestData {
        request.suggestions = vec![PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::LocalSettings,
            behavior: PermissionBehavior::Allow,
            rules: vec![PermissionRuleValue::new(
                "PowerShell",
                Some(rule.to_string()),
            )],
        }];
        request
    }

    fn render_powershell(props: PowerShellPermissionRequestProps) -> String {
        element! {
            // The dialog writes AppState (`usePermissionRequestLogging`).
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(*theme::current())) {
                PowerShellPermissionRequest(
                    request: props.request,
                    worker_badge: props.worker_badge,
                    explainer_visible: props.explainer_visible,
                    explainer_load_state: props.explainer_load_state,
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

    /// Shows the answer `on_select` received, and the store's escape count,
    /// so a test can wait for the frame that carries them.
    #[component]
    fn PowerShellSelectHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let result = hooks.use_state(|| None::<PermissionPromptResponse>);
        let shown = result.read().as_ref().map(|response| {
            format!(
                "selected={:?} feedback={:?} escapes={}",
                response.choice,
                response.feedback,
                store.get().attribution.escape_count,
            )
        });
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            PowerShellPermissionRequest(
                                request: Some(powershell_request("Get-Process", "List processes")),
                                on_select: move |response: PermissionPromptResponse| {
                                    let mut result = result;
                                    result.set(Some(response));
                                },
                            )
                            #(shown.map(|text| element! { Text(content: text) }))
                        }
                    }
                }
            }
        }
    }

    /// Sends each key once the previous step's frame has shown what it
    /// waits for, and returns the last frame. Every step is a visible change.
    fn drive_powershell(steps: Vec<(TerminalEvent, &'static str)>) -> String {
        let (keys, events) = futures::channel::mpsc::unbounded();
        futures::executor::block_on(async move {
            let mut app = element!(PowerShellSelectHarness);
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

    /// CC `PowerShellPermissionRequest.tsx:286`: the shared Select's numbered
    /// options (UI-025).
    #[test]
    fn powershell_permission_options_are_numbered_like_the_shared_select() {
        let text = render_powershell(PowerShellPermissionRequestProps {
            request: Some(powershell_request("Get-Process", "List processes")),
            ..PowerShellPermissionRequestProps::default()
        });
        let rows = text.lines().map(str::trim_end).collect::<Vec<_>>();
        assert!(rows.contains(&" ❯ 1. Yes"), "canvas=\n{text}");
        assert!(rows.contains(&"   2. No"), "canvas=\n{text}");
    }

    /// A digit picks its option; "No" without feedback is an escape. Tab
    /// amends "Yes"; Esc rejects without feedback and counts.
    #[test]
    fn powershell_permission_keys_follow_the_shared_select() {
        let last = drive_powershell(vec![(key(KeyCode::Char('2')), "selected=")]);
        assert!(
            last.contains("selected=Deny feedback=None escapes=1"),
            "frame=\n{last}"
        );

        let last = drive_powershell(vec![
            (key(KeyCode::Tab), "and tell Claude what to do next"),
            (key(KeyCode::Char('o')), ""),
            (key(KeyCode::Char('k')), "Yes, ok"),
            (key(KeyCode::Enter), "selected="),
        ]);
        assert!(
            last.contains("selected=AllowOnce feedback=Some(\"ok\") escapes=0"),
            "frame=\n{last}"
        );

        let last = drive_powershell(vec![(key(KeyCode::Esc), "selected=")]);
        assert!(
            last.contains("selected=Deny feedback=None escapes=1"),
            "frame=\n{last}"
        );
    }

    #[test]
    fn powershell_permission_helpers_extract_command_and_choice_mapping() {
        let request = powershell_request("Get-Process", "List processes");
        assert_eq!(powershell_command_from_request(&request), "Get-Process");
        assert_eq!(
            powershell_description_from_request(&request).as_deref(),
            Some("List processes")
        );
        assert_eq!(
            powershell_tool_use_option_to_prompt_choice(PowerShellToolUseOptionValue::Yes),
            PermissionPromptChoice::AllowOnce
        );
        assert_eq!(
            powershell_tool_use_option_to_prompt_choice(
                PowerShellToolUseOptionValue::YesPrefixEdited
            ),
            PermissionPromptChoice::AlwaysAllow
        );
        assert_eq!(
            powershell_tool_use_option_to_prompt_choice(PowerShellToolUseOptionValue::No),
            PermissionPromptChoice::Deny
        );
    }

    /// A single-line command: the "don't ask again" option is the editable
    /// prefix input, prefilled with the command (CC `:83-85`).
    #[test]
    fn powershell_permission_request_renders_official_dialog_copy_options_and_footer() {
        let text = render_powershell(PowerShellPermissionRequestProps {
            request: Some(with_suggestion(
                powershell_request("Get-ChildItem -Recurse", "List files"),
                "Get-ChildItem -Recurse",
            )),
            worker_badge: Some(WorkerBadgeProps {
                name: "builder".to_string(),
                color: None,
            }),
            current_cwd: Some("C:/repo".to_string()),
            ..PowerShellPermissionRequestProps::default()
        });

        assert!(text.contains("PowerShell command"), "canvas=\n{text}");
        assert!(text.contains("· @builder"), "canvas=\n{text}");
        assert!(text.contains("Get-ChildItem -Recurse"), "canvas=\n{text}");
        assert!(text.contains("List files"), "canvas=\n{text}");
        assert!(text.contains("Do you want to proceed?"), "canvas=\n{text}");
        assert!(text.contains("Yes"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don’t ask again for: Get-ChildItem -Recurse"),
            "canvas=\n{text}"
        );
        assert!(text.contains("No"), "canvas=\n{text}");
        assert!(
            text.contains("Esc to cancel · Tab to amend"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter to confirm · Esc to cancel"),
            "PowerShellPermissionRequest uses PermissionDialog, not generic Dialog guide; canvas=\n{text}"
        );
    }

    /// CC `:83-85`: a multiline command starts with no editable prefix, so
    /// the "don't ask again" option falls back to the suggestions' label
    /// (`powershellToolUseOptions.tsx:56-92`).
    #[test]
    fn a_multiline_powershell_command_has_no_editable_prefix() {
        let text = render_powershell(PowerShellPermissionRequestProps {
            request: Some(with_suggestion(
                powershell_request("Get-ChildItem\nGet-Date", "List files"),
                "Get-ChildItem:*",
            )),
            current_cwd: Some("C:/repo".to_string()),
            ..PowerShellPermissionRequestProps::default()
        });
        assert!(
            text.contains("Yes, and don't ask again for Get-ChildItem commands in C:/repo"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("don’t ask again for:"), "canvas=\n{text}");
        assert_eq!(
            powershell_initial_editable_prefix("Get-ChildItem\nGet-Date"),
            None
        );
        assert_eq!(
            powershell_initial_editable_prefix("Get-ChildItem").as_deref(),
            Some("Get-ChildItem")
        );
    }

    /// Maps to: CC `PowerShellPermissionRequest.tsx:275-284` —
    /// `<PermissionRuleExplanation permissionResult={toolUseConfirm.permissionResult}
    /// toolType="command" />` is the first child of the `flexDirection="column"`
    /// Box, immediately before the `destructiveWarning` block, with `toolType`
    /// `"command"` at `:278`. `PermissionRuleExplanation.tsx:95-97` renders
    /// nothing when there is no reason.
    #[test]
    fn powershell_permission_request_matches_official_rule_explanation_mount() {
        let mut request = powershell_request("Remove-Item -Recurse", "Delete a tree");
        request.decision_reason = Some(
            crate::utils::permissions::permission_result::PermissionDecisionReason::Rule {
                rule: crate::types::permissions::PermissionRule {
                    source: PermissionRuleSource::LocalSettings,
                    rule_behavior: PermissionBehavior::Ask,
                    rule_value: PermissionRuleValue::new(
                        "PowerShell",
                        Some("Remove-Item:*".to_string()),
                    ),
                },
            },
        );

        let with_reason = render_powershell(PowerShellPermissionRequestProps {
            request: Some(request),
            ..PowerShellPermissionRequestProps::default()
        });

        assert!(
            with_reason
                .contains("Permission rule PowerShell(Remove-Item:*) requires confirmation for"),
            "canvas=\n{with_reason}"
        );
        assert!(
            with_reason.contains("command."),
            "toolType is \"command\" at CC :278; canvas=\n{with_reason}"
        );
        // CC :276-279 opens the column Box, above the :280-284
        // destructiveWarning block and the question.
        let explanation_at = with_reason
            .find("Permission rule PowerShell(Remove-Item:*)")
            .expect("explanation rendered");
        let question_at = with_reason
            .find("Do you want to proceed?")
            .expect("question rendered");
        assert!(
            explanation_at < question_at,
            "explanation must precede the question; canvas=\n{with_reason}"
        );

        let without_reason = render_powershell(PowerShellPermissionRequestProps {
            request: Some(powershell_request("Remove-Item -Recurse", "Delete a tree")),
            ..PowerShellPermissionRequestProps::default()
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
    fn powershell_permission_request_renders_explainer_content_and_footer_hint() {
        // The explainer is on: the config leaves `permissionExplainerEnabled`
        // unset.
        let text = render_powershell(PowerShellPermissionRequestProps {
            request: Some(powershell_request("Get-ChildItem", "List files")),
            explainer_visible: true,
            explainer_load_state: PermissionExplanationLoadState::Ready(PermissionExplanation {
                risk_level: RiskLevel::Medium,
                explanation: "Lists directory entries.".to_string(),
                reasoning: "I need to inspect available files.".to_string(),
                risk: "Could reveal filenames".to_string(),
            }),
            ..PowerShellPermissionRequestProps::default()
        });

        assert!(text.contains("Get-ChildItem"), "canvas=\n{text}");
        assert!(
            !text.contains("List files"),
            "official hides the request description when explainer is visible; canvas=\n{text}"
        );
        assert!(text.contains("Lists directory entries."), "canvas=\n{text}");
        assert!(
            text.contains("I need to inspect available files."),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Med risk: Could reveal filenames"),
            "canvas=\n{text}"
        );
        assert!(text.contains("ctrl+e to hide"), "canvas=\n{text}");
    }

    #[test]
    fn powershell_permission_response_preserves_shell_feedback() {
        let request = powershell_request("Get-Process", "List processes");
        let mut accept_selection =
            PowerShellPermissionSelection::new(PowerShellToolUseOptionValue::Yes);
        accept_selection.accept_feedback = Some("  inspect the process list  ".to_string());
        let accept_response =
            powershell_tool_use_selection_to_prompt_response(&accept_selection, &request, &[]);
        assert_eq!(accept_response.choice, PermissionPromptChoice::AllowOnce);
        assert_eq!(
            accept_response.feedback.as_deref(),
            Some("inspect the process list")
        );
        assert!(accept_response.permission_updates_explicit);

        let mut reject_selection =
            PowerShellPermissionSelection::new(PowerShellToolUseOptionValue::No);
        reject_selection.reject_feedback = Some("  use Get-Service instead  ".to_string());
        let reject_response =
            powershell_tool_use_selection_to_prompt_response(&reject_selection, &request, &[]);
        assert_eq!(reject_response.choice, PermissionPromptChoice::Deny);
        assert_eq!(
            reject_response.feedback.as_deref(),
            Some("use Get-Service instead")
        );

        // CC `(editablePrefix ?? '').trim()` (`:170`): JS `trim()`, which also
        // strips U+FEFF.
        let mut prefix_selection =
            PowerShellPermissionSelection::new(PowerShellToolUseOptionValue::YesPrefixEdited);
        prefix_selection.editable_prefix = Some("\u{feff}Get-Process ".to_string());
        let prefix_response =
            powershell_tool_use_selection_to_prompt_response(&prefix_selection, &request, &[]);
        assert_eq!(
            prefix_response.permission_updates,
            vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "PowerShell",
                    Some("Get-Process".to_string())
                )],
            }]
        );
    }

    /// No destructive warning: CC reads it behind
    /// `tengu_destructive_command_warning`, whose default is off (`:65-70`).
    #[test]
    fn powershell_permission_request_shows_no_destructive_warning_by_default() {
        let text = render_powershell(PowerShellPermissionRequestProps {
            request: Some(powershell_request(
                "Remove-Item -Recurse target",
                "Remove output",
            )),
            ..PowerShellPermissionRequestProps::default()
        });

        assert!(text.contains("PowerShell command"), "canvas=\n{text}");
        let warning =
            crate::tools::powershell_tool::destructive_command_warning::get_destructive_command_warning(
                "Remove-Item -Recurse target",
            )
            .expect("the command has a warning to show");
        assert!(!text.contains(warning), "canvas=\n{text}");
    }

    #[test]
    fn powershell_permission_request_enter_and_escape_dispatch_official_option_values() {
        let selected = Arc::new(Mutex::new(Vec::new()));
        let selected_for_handler = Arc::clone(&selected);

        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    PowerShellPermissionRequest(
                    request: Some(powershell_request("Get-Process", "List processes")),
                    on_select: move |response: PermissionPromptResponse| {
                        selected_for_handler.lock().expect("selected mutex").push(response.choice);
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
            *selected.lock().expect("selected mutex"),
            vec![PermissionPromptChoice::Deny, PermissionPromptChoice::Deny]
        );
    }
}
