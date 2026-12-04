//! Maps to: CC `components/permissions/PermissionRequest.tsx`.

use super::ask_user_question_permission_request::AskUserQuestionPermissionRequest;
use super::bash_permission_request::{
    BashPermissionRequest, bash_command_from_request, bash_tool_use_selection_to_prompt_response,
};
use super::enter_plan_mode_permission_request::{
    EnterPlanModePermissionRequest, enter_plan_mode_permission_option_to_prompt_choice,
};
use super::exit_plan_mode_permission_request::ExitPlanModePermissionRequest;
use super::fallback_permission_request::FallbackPermissionRequest;
use super::file_edit_permission_request::FileEditPermissionRequest;
use super::file_write_permission_request::FileWritePermissionRequest;
use super::filesystem_permission_request::FilesystemPermissionRequest;
use super::notebook_edit_permission_request::NotebookEditPermissionRequest;
use super::powershell_permission_request::{
    PowerShellPermissionRequest, powershell_tool_use_selection_to_prompt_response,
};
use super::sed_edit_permission_request::SedEditPermissionRequest;
use super::skill_permission_request::SkillPermissionRequest;
use super::web_fetch_permission_request::{
    WebFetchPermissionRequest, web_fetch_permission_option_to_prompt_response,
};
use super::worker_badge::WorkerBadgeProps;
use crate::tools::bash_tool::sed_edit_parser::parse_sed_edit_command;
use crate::types::message::Message;
use crate::types::permissions::{
    PermissionBehavior, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionUpdate, PermissionUpdateDestination,
};
use iocraft::prelude::*;
use std::sync::Arc;

#[derive(Default, Props)]
pub struct PermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub on_select: Handler<PermissionPromptChoice>,
    /// Maps to CC `ToolUseConfirm.onAllow(updatedInput, ...)` for interactive
    /// permission UIs that update the tool input before execution.
    ///
    /// The answer carries the `toolUseID` of the row this dialog was handed
    /// (stamped in [`PermissionRequest`], not by the leaf dialogs). CC needs no
    /// such field: its dialogs call `toolUseConfirm.onAllow(...)` on the ROW
    /// object they were given (`PermissionRequest.tsx:196-231` forwards
    /// `toolUseConfirm` to the concrete component; ast-grep
    /// `toolUseConfirm.onAllow($$$)` over `components/permissions/` — every
    /// answer site is a method on the row), so a queue that changed since the
    /// render cannot mis-address it. This port's answer is a value travelling
    /// back to the REPL, so it names its row explicitly.
    pub on_select_response: Handler<PermissionPromptResponse>,
    /// Maps to CC `ToolUseConfirm.workerBadge` forwarded to concrete
    /// permission request UIs.
    pub worker_badge: Option<WorkerBadgeProps>,
    /// Maps to: CC `PermissionRequestProps.verbose` (`PermissionRequest.tsx:121`).
    /// Its producer is the REPL: `useAppState(s => s.verbose)` (`REPL.tsx:973`)
    /// passed at `:6045`, and `PermissionRequest` forwards it unchanged to
    /// whichever concrete dialog it selected (`:227`).
    ///
    /// Only three CC dialogs read it — `FilesystemPermissionRequest.tsx:65-68`
    /// (`renderToolUseMessage(input, { theme, verbose })`),
    /// `NotebookEditPermissionRequest.tsx:67-68` (`verbose` + the 120/80 diff
    /// width) and `WebFetchPermissionRequest.tsx:127`. Bash/PowerShell/Fallback
    /// hardcode `verbose: true` at their own render sites
    /// (`BashPermissionRequest.tsx:522`, `PowerShellPermissionRequest.tsx:250`,
    /// `FallbackPermissionRequest.tsx:170`) and ignore the prop.
    pub verbose: bool,
    /// Maps to: CC `toolUseContext.messages` consumed by permission explainer.
    pub messages: Arc<Vec<Message>>,
    /// Maps to CC `PermissionRequestProps.onReject` reaching
    /// `toolUseConfirm.onReject()` — the `app:interrupt` keybinding at
    /// `PermissionRequest.tsx:206-214` (CC's Ctrl-C; Cometix binds Ctrl-C to
    /// `app:exit`, so here it is a key a user binds to it). CC's Esc leg reaches the same row method
    /// through `PermissionPrompt.tsx:219-231` → `FallbackPermissionRequest.tsx:108-121`;
    /// in this port Esc is a `Deny` on
    /// [`on_select_response`](PermissionRequestProps::on_select_response)
    /// instead (`fallback_permission_request.rs:272-275`), so both legs now
    /// name their row.
    ///
    /// Carries the `toolUseID` of the row this dialog was handed, for the same
    /// reason `on_select_response` does.
    pub on_cancel: Handler<String>,
    /// Maps to: CC `PermissionRequestProps.onReject` (`:120`), the REPL's
    /// `handleQueuedCommandOnCancel` (`REPL.tsx:2883-2899`, `:6037`): the
    /// dialogs call it on their reject paths, and `app:interrupt` does
    /// (`:206-214`).
    pub on_reject: Handler<()>,
}

fn emit_prompt_choice(
    on_select: &Handler<PermissionPromptChoice>,
    on_select_response: &Handler<PermissionPromptResponse>,
    choice: PermissionPromptChoice,
) {
    (on_select)(choice);
    (on_select_response)(PermissionPromptResponse::new(choice));
}

fn emit_prompt_response(
    on_select: &Handler<PermissionPromptChoice>,
    on_select_response: &Handler<PermissionPromptResponse>,
    response: PermissionPromptResponse,
) {
    (on_select)(response.choice);
    (on_select_response)(response);
}

#[component]
pub fn PermissionRequest(
    props: &PermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to: CC `isPermissionExplainerEnabled()` (permissionExplainer.ts:139-141),
    // a config-only gate CC reads leaf-local in `usePermissionExplainerUI`
    // (PermissionExplanation.tsx:101). Re-derived from the live global config on
    // every render so `/config` flips apply mid-session (no AppState snapshot);
    // moving the read fully into `use_permission_explanation` (dropping the
    // prop threading) is a deferred stricter-shape follow-up.
    let permission_explainer_enabled =
        crate::utils::permissions::permission_explainer::is_permission_explainer_enabled(
            &crate::utils::config::load_global_config(),
        );
    let request = props.request.clone().unwrap_or(PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Tool".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Tool", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    });

    // Maps to: CC `PermissionRequest.tsx:196-231` — the dispatcher hands the
    // concrete dialog the ROW (`toolUseConfirm`), and every answer site is a
    // method on that row (`toolUseConfirm.onAllow(...)`, `.onReject()`), so an
    // answer can only ever reach the entry the user was actually shown. This
    // port's leaf dialogs emit a `PermissionPromptResponse` value instead, and
    // the REPL used to apply it to `queue[0]` — which is a DIFFERENT row once a
    // teammate abort or a recheck sweep withdrew the head between the render
    // and the keypress. Stamping the rendered row's `toolUseID` here is that
    // structural addressing, made explicit: this is the one place that knows
    // which row is on screen.
    //
    // An empty id is the props-default request (no row at all), which no
    // production caller renders; it stays `None` so the REPL keeps its
    // head-of-queue fallback rather than looking up `""`.
    let rendered_tool_use_id =
        (!request.tool_use_id.is_empty()).then(|| request.tool_use_id.clone());
    let props_on_select_response = props.on_select_response.clone();
    let stamp_tool_use_id = rendered_tool_use_id.clone();
    let on_select_response =
        Handler::<PermissionPromptResponse>::from(move |mut response: PermissionPromptResponse| {
            response.tool_use_id = stamp_tool_use_id.clone();
            (props_on_select_response)(response);
        });
    // CC `PermissionRequest.tsx:206-214` `toolUseConfirm.onReject()` — the
    // cancel leg addresses the same row, so it carries the same id. The leaf
    // dialogs keep CC's `onReject()` arity (no argument).
    let props_on_cancel = props.on_cancel.clone();
    let cancel_tool_use_id = rendered_tool_use_id.unwrap_or_default();
    let on_cancel = Handler::<()>::from(move |_: ()| {
        (props_on_cancel)(cancel_tool_use_id.clone());
    });
    // CC :206-214: app:interrupt (CC's Ctrl+C; not Cometix's, which binds
    // Ctrl+C to app:exit) rejects whichever dialog shows. It runs after the
    // dialog's own listeners, as a parent's do; the REPL's cancel handler
    // leaves it the key while the dialog's list registers an overlay.
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "app:interrupt",
        crate::keybindings::types::ContextName::Confirmation,
        || true,
        {
            let on_cancel = on_cancel.clone();
            let on_reject = props.on_reject.clone();
            // CC `onDone(); onReject(); toolUseConfirm.onReject()`.
            move || {
                on_reject(());
                on_cancel(());
                true
            }
        },
    );

    if request.tool_name.eq_ignore_ascii_case("bash") {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();
        let command = bash_command_from_request(&request);
        // Maps to CC `BashPermissionRequest` top-level sed delegation. Rust
        // performs the branch at the permission dispatch seam so the official
        // `_simulatedSedEdit` updated-input payload can be emitted through
        // `PermissionPromptResponse` before the generic Bash option adapter.
        if let Some(sed_info) = parse_sed_edit_command(&command) {
            return element! {
                SedEditPermissionRequest(
                    request: Some(request.clone()),
                    sed_info: Some(sed_info),
                    worker_badge: props.worker_badge.clone(),
                    on_reject: props.on_reject.clone(),
                    on_select: move |response| {
                        emit_prompt_response(&on_select, &on_select_response, response);
                    },
                )
            }
            .into_any();
        }

        let sandbox_settings = crate::utils::settings::get_initial_settings();
        let sandboxing_enabled =
            crate::utils::sandbox::sandbox_adapter::get_sandbox_enabled_setting(&sandbox_settings);
        let is_sandboxed = sandboxing_enabled
            && crate::tools::bash_tool::should_use_sandbox::should_use_sandbox(
                &crate::tools::bash_tool::should_use_sandbox::SandboxInput {
                    command: Some(command.clone()),
                    dangerously_disable_sandbox: request
                        .input
                        .get("dangerouslyDisableSandbox")
                        .or_else(|| request.input.get("dangerously_disable_sandbox"))
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                },
            );
        let destructive_warning = crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::DestructiveCommandWarning,
        )
        .then(|| {
            crate::tools::bash_tool::destructive_command_warning::get_destructive_command_warning(
                &command,
            )
            .map(str::to_string)
        })
        .flatten();
        let suggestions = request.suggestions.clone();
        // Maps to BashPermissionRequest's lazy editable-prefix initializer.
        // Compound commands retain the backend's complete suggestion set;
        // only a single Bash rule can seed the editable field.
        let editable_prefix = if request.is_compound_command {
            let bash_rules = suggestions
                .iter()
                .filter_map(|update| match update {
                    PermissionUpdate::AddRules { rules, .. }
                    | PermissionUpdate::ReplaceRules { rules, .. } => Some(rules),
                    _ => None,
                })
                .flatten()
                .filter(|rule| {
                    rule.tool_name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
                        && rule
                            .rule_content
                            .as_ref()
                            .is_some_and(|value| !value.is_empty())
                })
                .collect::<Vec<_>>();
            (bash_rules.len() == 1)
                .then(|| bash_rules[0].rule_content.clone())
                .flatten()
        } else {
            crate::tools::bash_tool::bash_permissions::get_simple_command_prefix(&command)
                .or_else(|| {
                    crate::tools::bash_tool::bash_permissions::get_first_word_prefix(&command)
                })
                .map(|prefix| format!("{prefix}:*"))
                .or_else(|| Some(command.clone()))
        };
        let response_request = request.clone();
        let response_suggestions = suggestions.clone();

        return element! {
            BashPermissionRequest(
                request: Some(request),
                suggestions: suggestions,
                worker_badge: props.worker_badge.clone(),
                sandboxing_enabled: sandboxing_enabled,
                is_sandboxed: is_sandboxed,
                destructive_warning: destructive_warning,
                editable_prefix: editable_prefix,
                editable_prefix_input_enabled: true,
                explainer_enabled: permission_explainer_enabled,
                messages: Arc::clone(&props.messages),
                on_reject: props.on_reject.clone(),
                on_select: move |selection| {
                    emit_prompt_response(
                        &on_select,
                        &on_select_response,
                        bash_tool_use_selection_to_prompt_response(
                            &selection,
                            &response_request,
                            &response_suggestions,
                        ),
                    );
                },
            )
        }
        .into_any();
    }
    if request.tool_name.eq_ignore_ascii_case("powershell") {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();
        let suggestions = request
            .rule
            .rule_content
            .as_ref()
            .filter(|content| !content.trim().is_empty())
            .map(|_| PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![request.rule.clone()],
            })
            .into_iter()
            .collect::<Vec<_>>();
        let editable_prefix = request.rule.rule_content.clone();
        // Maps to: CC `PowerShellPermissionRequest.tsx:65-70` — the same
        // `tengu_destructive_command_warning` gate the Bash branch uses, but
        // reading the PowerShell pattern table
        // (`tools/PowerShellTool/destructiveCommandWarning.ts`), NOT Bash's.
        // The prop existed on the component and was never supplied, so this
        // dialog's warning row could not render at all.
        let destructive_warning = crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::DestructiveCommandWarning,
        )
        .then(|| {
            crate::tools::powershell_tool::destructive_command_warning::get_destructive_command_warning(
                request
                    .input
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
            )
            .map(str::to_string)
        })
        .flatten();
        let response_request = request.clone();
        let response_suggestions = suggestions.clone();

        return element! {
            PowerShellPermissionRequest(
                request: Some(request),
                suggestions: suggestions,
                worker_badge: props.worker_badge.clone(),
                destructive_warning: destructive_warning,
                editable_prefix: editable_prefix,
                editable_prefix_input_enabled: true,
                explainer_enabled: permission_explainer_enabled,
                messages: Arc::clone(&props.messages),
                on_reject: props.on_reject.clone(),
                on_select: move |selection| {
                    emit_prompt_response(
                        &on_select,
                        &on_select_response,
                        powershell_tool_use_selection_to_prompt_response(
                            &selection,
                            &response_request,
                            &response_suggestions,
                        ),
                    );
                },
            )
        }
        .into_any();
    }
    if request.tool_name == "AskUserQuestion" {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            AskUserQuestionPermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: move |response| {
                    emit_prompt_response(&on_select, &on_select_response, response);
                },
            )
        }
        .into_any();
    }
    if request.tool_name.eq_ignore_ascii_case("webfetch") {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        let response_request = request.clone();

        return element! {
            WebFetchPermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                // CC `PermissionRequest.tsx:227` forwards the prop unchanged.
                verbose: props.verbose,
                on_select: move |value| {
                    emit_prompt_response(
                        &on_select,
                        &on_select_response,
                        web_fetch_permission_option_to_prompt_response(value, &response_request),
                    );
                },
            )
        }
        .into_any();
    }
    if request.tool_name == "EnterPlanMode" {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            EnterPlanModePermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: move |value| {
                    emit_prompt_choice(&on_select, &on_select_response, enter_plan_mode_permission_option_to_prompt_choice(value));
                },
            )
        }
        .into_any();
    }
    if request.tool_name == "ExitPlanMode" {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            ExitPlanModePermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                // Maps to: CC `hooks/toolPermission/PermissionContext.ts:269-316` single callback resolution.
                on_select: move |response| {
                    emit_prompt_response(&on_select, &on_select_response, response);
                },
            )
        }
        .into_any();
    }
    if matches!(request.tool_name.as_str(), "Read" | "Glob" | "Grep") {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            FilesystemPermissionRequest(
                request: Some(request.clone()),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                // CC `PermissionRequest.tsx:227` forwards the prop unchanged.
                verbose: props.verbose,
                on_select: on_select,
                on_select_response: on_select_response,
            )
        }
        .into_any();
    }
    if matches!(
        request.tool_name.as_str(),
        "Edit" | "FileEdit" | "MultiEdit"
    ) {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            FileEditPermissionRequest(
                request: Some(request.clone()),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: on_select,
                on_select_response: on_select_response,
            )
        }
        .into_any();
    }
    if matches!(request.tool_name.as_str(), "Write" | "FileWrite") {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            FileWritePermissionRequest(
                request: Some(request.clone()),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: on_select,
                on_select_response: on_select_response,
            )
        }
        .into_any();
    }
    if request.tool_name == "NotebookEdit" {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            NotebookEditPermissionRequest(
                request: Some(request.clone()),
                // Re-derived 2026-08-26 (#134): CC
                // `NotebookEditPermissionRequest.tsx:67-68` passes
                // `verbose={props.verbose}` (and picks the 120/80 diff width from
                // it), not a literal `true`. The port hardcoded `true` only
                // because no producer existed above this component.
                verbose: props.verbose,
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: on_select,
                on_select_response: on_select_response,
            )
        }
        .into_any();
    }
    if request.tool_name == "Skill" {
        let on_select = props.on_select.clone();
        let on_select_response = on_select_response.clone();

        return element! {
            SkillPermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: Handler::from(move |response| {
                    emit_prompt_response(&on_select, &on_select_response, response);
                }),
            )
        }
        .into_any();
    }

    let on_select = props.on_select.clone();

    element! {
        FallbackPermissionRequest(
            request: Some(request),
            worker_badge: props.worker_badge.clone(),
            on_reject: props.on_reject.clone(),
            on_select: Handler::from(move |response| {
                emit_prompt_response(&on_select, &on_select_response, response);
            }),
        )
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::messages_list::Messages;
    use crate::components::prompt_input::PromptInput;
    use crate::types::message::RenderableMessage;
    use crate::types::permissions::{PermissionMode, PermissionRuleValue};
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::Mutex;

    /// The store a mounted request reads: the Bash request, its debug info
    /// and the file dialogs subscribe to its permission context, as CC's
    /// always mount under the REPL's AppStateProvider.
    fn store() -> crate::state::store::AppStore {
        crate::state::store::AppStore::new(Default::default(), None)
    }

    fn bash_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Bash".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "echo permission-gated".to_string(),
            input: serde_json::json!({ "command": "echo permission-gated" }),
            call_input: None,
            rule: PermissionRuleValue::new("Bash", Some("echo permission-gated:*".to_string())),
            suggestions: vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "Bash",
                    Some("echo permission-gated:*".to_string()),
                )],
            }],
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn powershell_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "PowerShell".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "Get-ChildItem".to_string(),
            input: serde_json::json!({ "command": "Get-ChildItem" }),
            call_input: None,
            rule: PermissionRuleValue::new("PowerShell", Some("Get-ChildItem".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn web_fetch_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "WebFetch".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "Fetch https://example.com/docs".to_string(),
            message: String::new(),
            input_summary: "https://example.com/docs".to_string(),
            input: serde_json::json!({
                "url": "https://example.com/docs",
                "prompt": "summarize"
            }),
            call_input: None,
            rule: PermissionRuleValue::new("WebFetch", Some("domain:example.com".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn ask_user_question_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu_ask".to_string(),
            tool_name: "AskUserQuestion".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: String::new(),
            input: serde_json::json!({
                "questions": [{
                    "question": "Proceed?",
                    "header": "Proceed",
                    "options": [
                        {"label": "Yes", "description": "Continue"},
                        {"label": "No", "description": "Stop"}
                    ]
                }]
            }),
            call_input: None,
            rule: PermissionRuleValue::new("AskUserQuestion", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn read_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Read".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "/repo/src/main.rs".to_string(),
            input: serde_json::json!({ "file_path": "/repo/src/main.rs" }),
            call_input: None,
            rule: PermissionRuleValue::new("Read", Some("/repo/src/main.rs".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn edit_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Edit".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "/repo/src/lib.rs".to_string(),
            input: serde_json::json!({
                "file_path": "/repo/src/lib.rs",
                "old_string": "old()",
                "new_string": "new()"
            }),
            call_input: None,
            rule: PermissionRuleValue::new("Edit", Some("/repo/src/lib.rs".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn write_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Write".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "/repo/src/new.rs".to_string(),
            input: serde_json::json!({
                "file_path": "/repo/src/new.rs",
                "content": "fn main() {}"
            }),
            call_input: None,
            rule: PermissionRuleValue::new("Write", Some("/repo/src/new.rs".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn notebook_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "NotebookEdit".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: "/repo/notebooks/demo.ipynb".to_string(),
            input: serde_json::json!({
                "notebook_path": "/repo/notebooks/demo.ipynb",
                "cell_id": "abc123",
                "new_source": "print('hello')",
                "cell_type": "code",
                "edit_mode": "replace"
            }),
            call_input: None,
            rule: PermissionRuleValue::new(
                "NotebookEdit",
                Some("/repo/notebooks/demo.ipynb".to_string()),
            ),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn enter_plan_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "EnterPlanMode".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: String::new(),
            input: serde_json::json!({}),
            call_input: None,
            rule: PermissionRuleValue::new("EnterPlanMode", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn exit_plan_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "ExitPlanMode".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: String::new(),
            // V2 reads the plan from the plan file, not the input.
            input: serde_json::json!({}),
            call_input: None,
            rule: PermissionRuleValue::new("ExitPlanMode", Some("plan".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Plan,
        }
    }

    fn custom_tool_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "CustomTool".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "custom description".to_string(),
            message: String::new(),
            input_summary: "arg".to_string(),
            // `renderToolUseMessage` for a tool with no bespoke renderer reads
            // the first of description/command/file_path/path — the raw input is
            // never stringified into the dialog.
            input: serde_json::json!({ "description": "arg" }),
            call_input: None,
            rule: PermissionRuleValue::new("CustomTool", Some("arg".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn modified_key(code: KeyCode, modifiers: KeyModifiers) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, code);
        event.modifiers = modifiers;
        TerminalEvent::Key(event)
    }

    /// Drive a dialog element with `events` until it settles, so the answer
    /// callbacks have fired.
    async fn drive_dialog(app: AnyElement<'static>, events: Vec<TerminalEvent>) {
        drive_dialog_with(
            app,
            events,
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
        )
        .await;
    }

    /// The default bindings plus F6 for `app:interrupt`: Cometix binds Ctrl+C
    /// to `app:exit`, so the dispatcher's interrupt is reached through a key a
    /// user binds to it.
    fn runtime_with_interrupt_key() -> crate::keybindings::keybinding_context::KeybindingRuntime {
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: crate::keybindings::parser::parse_chord("f6"),
            action: Some("app:interrupt".to_string()),
            context: crate::keybindings::types::ContextName::Global,
        });
        crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings)
    }

    async fn drive_dialog_with(
        app: AnyElement<'static>,
        events: Vec<TerminalEvent>,
        runtime: crate::keybindings::keybinding_context::KeybindingRuntime,
    ) {
        // The dialogs answer through keybindings (their Select's, and the
        // dispatcher's app:interrupt), so they run under a runtime. A Ctrl+C
        // no dialog takes leaves the loop running (`play_keys` ignores the
        // framework's Ctrl+C exit, as production does).
        let app = element! {
            ContextProvider(value: Context::owned(runtime)) {
                ContextProvider(value: Context::owned(store())) {
                    #(vec![app])
                }
            }
        }
        .into_any();
        crate::utils::test_render::play_keys_async(
            app,
            (120, 30),
            crate::utils::test_render::KeyBatch::each(events),
        )
        .await;
    }

    /// Maps to: CC `components/permissions/PermissionRequest.tsx:196-231` — the
    /// dispatcher hands the concrete dialog the ROW, and the dialog answers by
    /// calling a method ON that row (`toolUseConfirm.onAllow(...)` /
    /// `.onReject()`; ast-grep `toolUseConfirm.onAllow($$$)` over
    /// `components/permissions/` shows every answer site is such a method).
    /// The answer therefore cannot reach any entry but the one rendered.
    ///
    /// This port's answer is a value the REPL applies to its queue, so it names
    /// the rendered row instead. OLD SHAPE: nothing named it, and
    /// `screens/repl.rs#on_permission_response` applied it to `queue[0]` — the
    /// assertion below (`Some("toolu")`) failed with `None`, and a queue whose
    /// head had been withdrawn between render and keypress took the answer on
    /// the successor's behalf.
    #[tokio::test]
    async fn a_dialog_answer_names_the_row_the_dialog_rendered() {
        let answers = Arc::new(Mutex::new(Vec::<PermissionPromptResponse>::new()));
        let recorder = answers.clone();
        drive_dialog(
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    PermissionRequest(
                        request: Some(custom_tool_request()),
                        on_select_response: move |response| recorder.lock().unwrap().push(response),
                        on_cancel: move |_| {},
                    )
                }
            }
            .into_any(),
            vec![key(KeyCode::Enter)],
        )
        .await;

        let answers = answers.lock().unwrap();
        let answer = answers.first().expect("Enter answers the dialog");
        assert_eq!(answer.choice, PermissionPromptChoice::AllowOnce);
        assert_eq!(answer.tool_use_id.as_deref(), Some("toolu"));
    }

    /// Maps to: CC `PermissionRequest.tsx:206-214` — the `app:interrupt`
    /// keybinding rejects through `toolUseConfirm.onReject()`, i.e. the
    /// rendered row's own callback. The cancel leg needs the same address as the
    /// allow leg, or an interrupt that arrives after its row was withdrawn drops
    /// the successor instead. (Cometix binds Ctrl+C to `app:exit`; F6 stands in
    /// for a key a user binds to `app:interrupt`.)
    ///
    /// OLD SHAPE: `on_cancel` was `Handler<()>` and carried nothing, so
    /// `screens/repl.rs#on_permission_cancel` denied `queue[0]`.
    #[tokio::test]
    async fn a_dialog_cancel_names_the_row_the_dialog_rendered() {
        let cancelled = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorder = cancelled.clone();
        drive_dialog_with(
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    PermissionRequest(
                        request: Some(custom_tool_request()),
                        on_cancel: move |tool_use_id| recorder.lock().unwrap().push(tool_use_id),
                    )
                }
            }
            .into_any(),
            vec![key(KeyCode::F(6))],
            runtime_with_interrupt_key(),
        )
        .await;

        assert_eq!(cancelled.lock().unwrap().as_slice(), &["toolu".to_string()]);
    }

    fn skill_request() -> PermissionRequestData {
        PermissionRequestData {
            tool_name: "Skill".to_string(),
            input: serde_json::json!({ "skill": "deploy" }),
            rule: PermissionRuleValue::new("Skill", Some("deploy".to_string())),
            ..custom_tool_request()
        }
    }

    /// Maps to: CC `PermissionRequest.tsx:206-214` over
    /// `PermissionPrompt.tsx:219-231`: `app:interrupt` is the dispatcher's
    /// (the row's `onReject`), Esc the prompt's own cancel (a rejection
    /// answer); the prompt keeps no interrupt of its own, so each key reaches
    /// exactly one of them. Ctrl+C reaches neither: Cometix binds it to
    /// `app:exit` (2.0.x semantics), which this dialog does not take.
    #[tokio::test]
    async fn a_prompt_dialog_leaves_the_interrupt_to_the_dispatcher_and_answers_esc() {
        for (event, cancels, answers) in [
            (key(KeyCode::F(6)), vec!["toolu".to_string()], vec![]),
            (
                key(KeyCode::Esc),
                vec![],
                vec![PermissionPromptChoice::Deny],
            ),
            (
                modified_key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                vec![],
                vec![],
            ),
        ] {
            let cancelled = Arc::new(Mutex::new(Vec::<String>::new()));
            let answered = Arc::new(Mutex::new(Vec::<PermissionPromptChoice>::new()));
            let (cancel_recorder, answer_recorder) = (cancelled.clone(), answered.clone());
            drive_dialog_with(
                element! {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        PermissionRequest(
                            request: Some(skill_request()),
                            on_select_response: move |response: PermissionPromptResponse| {
                                answer_recorder.lock().unwrap().push(response.choice)
                            },
                            on_cancel: move |tool_use_id| cancel_recorder.lock().unwrap().push(tool_use_id),
                        )
                    }
                }
                .into_any(),
                vec![event.clone()],
                runtime_with_interrupt_key(),
            )
            .await;
            assert_eq!(*cancelled.lock().unwrap(), cancels, "{event:?}");
            assert_eq!(*answered.lock().unwrap(), answers, "{event:?}");
        }
    }

    #[derive(Default, Props)]
    struct CountedDialogProps {
        request: Option<PermissionRequestData>,
        store: Option<crate::state::store::AppStore>,
    }

    /// The dispatcher keyed by its row, as the REPL mounts it (CC
    /// `REPL.tsx:6034-6035`); F5 remounts it under a new key, as a row
    /// shown again would be.
    #[component]
    fn CountedDialog(
        props: &CountedDialogProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let store = props.store.clone().expect("a store");
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let mut mounts = hooks.use_state(|| 0u32);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::F(5),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                mounts.set(mounts.get() + 1);
            }
        });
        let request = props.request.clone().expect("a request");
        let key = format!("{}-{}", request.tool_use_id, mounts.get());
        element! {
            ContextProvider(value: Context::owned(store)) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            PermissionRequest(key: key, request: Some(request))
                            Text(content: format!("mounts={}", mounts.get()))
                        }
                    }
                }
            }
        }
    }

    /// CC `hooks.ts:101-209`: `usePermissionRequestLogging` is mounted by the
    /// Bash, PowerShell, WebFetch, Skill and Fallback dialogs and by
    /// FilePermissionDialog (so once for each file dialog, the sed edit
    /// included), and by no other — each counts its row once; a row mounted
    /// again counts again (`:112-113`).
    #[test]
    fn permission_dialogs_count_their_prompt_where_cc_logs_it() {
        let sed_path = std::env::temp_dir().join(format!(
            "cometix-permission-count-{}.txt",
            uuid::Uuid::new_v4().simple()
        ));
        let mut sed = bash_request();
        let sed_command = format!("sed -i 's/old/new/' {}", sed_path.display());
        sed.input = serde_json::json!({ "command": sed_command });
        let cases = [
            (bash_request(), "Bash command", 1),
            (sed, "Edit file", 1),
            (powershell_request(), "PowerShell command", 1),
            (web_fetch_request(), "Fetch", 1),
            (skill_request(), "Use skill", 1),
            (custom_tool_request(), "Tool use", 1),
            (read_request(), "Read file", 1),
            (edit_request(), "Edit file", 1),
            (write_request(), "Create file", 1),
            (notebook_request(), "Edit notebook", 1),
            (ask_user_question_request(), "Proceed?", 0),
            (enter_plan_request(), "Enter plan mode?", 0),
            (exit_plan_request(), "Exit plan mode?", 0),
        ];
        for (request, title, expected) in cases {
            let tool = request.tool_name.clone();
            let store = store();
            crate::utils::test_render::play_keys(
                element!(CountedDialog(request: Some(request), store: Some(store.clone())))
                    .into_any(),
                (120, 40),
                vec![crate::utils::test_render::KeyBatch::after(
                    title,
                    Vec::new(),
                )],
            );
            assert_eq!(
                store.get().attribution.permission_prompt_count,
                expected,
                "{tool} ({title})"
            );
        }

        // The same row mounted again under a new key counts again.
        let store = store();
        crate::utils::test_render::play_keys(
            element!(CountedDialog(request: Some(web_fetch_request()), store: Some(store.clone())))
                .into_any(),
            (120, 40),
            vec![
                crate::utils::test_render::KeyBatch::after("Fetch", vec![key(KeyCode::F(5))]),
                crate::utils::test_render::KeyBatch::after("mounts=1", Vec::new()),
            ],
        );
        assert_eq!(store.get().attribution.permission_prompt_count, 2);
    }

    /// Plays `batches` against the dispatcher, its answer (`answer:<choice>`),
    /// `onReject` (`reject`) and `app:interrupt` cancel (`cancel`) writing to
    /// one log, and returns the log.
    async fn answer_log(
        request: PermissionRequestData,
        batches: Vec<crate::utils::test_render::KeyBatch>,
    ) -> Vec<String> {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let (answers, rejects, cancels) = (log.clone(), log.clone(), log.clone());
        let app = element! {
            ContextProvider(value: Context::owned(runtime_with_interrupt_key())) {
                ContextProvider(value: Context::owned(store())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        PermissionRequest(
                            request: Some(request),
                            on_select_response: move |response: PermissionPromptResponse| {
                                answers.lock().unwrap().push(format!("answer:{:?}", response.choice));
                            },
                            on_reject: move |()| rejects.lock().unwrap().push("reject".to_string()),
                            on_cancel: move |_| cancels.lock().unwrap().push("cancel".to_string()),
                        )
                    }
                }
            }
        }
        .into_any();
        crate::utils::test_render::play_keys_async(app, (120, 40), batches).await;
        let log = log.lock().unwrap().clone();
        log
    }

    /// Plays each way of answering the dialog for `request` once its `title`
    /// shows, and returns every way whose log differs from CC's: Esc and
    /// choosing No (the last option, which Up wraps to; not for
    /// AskUserQuestion, whose options answer the question) call `onReject`
    /// and reject the row; `app:interrupt` is the dispatcher's `onDone();
    /// onReject(); toolUseConfirm.onReject()` (`PermissionRequest.tsx:206-214`),
    /// so `reject` then `cancel`; Enter approves and calls no `onReject`.
    ///
    /// `onReject` comes first everywhere. Where CC calls it after the row's
    /// rejection (Bash, PowerShell, WebFetch, Skill, the fallback), that
    /// rejection settles a promise whose turn goes on only once the handler
    /// has returned, so CC's queue is popped before the turn reads it; this
    /// port's answer wakes the turn at once, so the dialogs call `on_reject`
    /// first to keep that.
    async fn on_reject_mismatches(
        request: PermissionRequestData,
        title: &'static str,
    ) -> Vec<String> {
        use crate::utils::test_render::KeyBatch;
        let rejected = ["reject", "answer:Deny"];
        let tool = request.tool_name.clone();
        let mut mismatches = Vec::new();
        let esc = answer_log(
            request.clone(),
            vec![KeyBatch::after(title, vec![key(KeyCode::Esc)])],
        )
        .await;
        if esc != rejected {
            mismatches.push(format!("{tool} ({title}) Esc: {esc:?}"));
        }
        if tool != "AskUserQuestion" {
            let no = answer_log(
                request.clone(),
                vec![
                    KeyBatch::after(title, vec![key(KeyCode::Up)]),
                    KeyBatch::new(vec![key(KeyCode::Enter)]),
                ],
            )
            .await;
            if no != rejected {
                mismatches.push(format!("{tool} ({title}) No: {no:?}"));
            }
        }
        let interrupted = answer_log(
            request.clone(),
            vec![KeyBatch::after(title, vec![key(KeyCode::F(6))])],
        )
        .await;
        if interrupted != ["reject", "cancel"] {
            mismatches.push(format!("{tool} ({title}) app:interrupt: {interrupted:?}"));
        }
        let approved = answer_log(
            request,
            vec![KeyBatch::after(title, vec![key(KeyCode::Enter)])],
        )
        .await;
        if !(approved.len() == 1
            && approved[0].starts_with("answer:")
            && approved[0] != "answer:Deny")
        {
            mismatches.push(format!("{tool} ({title}) Enter: {approved:?}"));
        }
        mismatches
    }

    /// Maps to: CC `REPL.tsx:6037` `onReject={handleQueuedCommandOnCancel}`,
    /// called by Bash and PowerShell's `handleReject`
    /// (`useShellPermissionFeedback.ts:108-115`) and by the sed edit, a file
    /// dialog (`usePermissionHandler.ts:173-175`).
    #[tokio::test]
    async fn the_shell_dialogs_call_on_reject_where_cc_rejects() {
        let mut sed = bash_request();
        sed.input = serde_json::json!({
            "command": format!(
                "sed -i 's/old/new/' {}",
                std::env::temp_dir()
                    .join(format!("cometix-on-reject-{}.txt", uuid::Uuid::new_v4().simple()))
                    .display()
            )
        });
        let mut mismatches = Vec::new();
        for (request, title) in [
            (bash_request(), "Bash command"),
            (sed, "Edit file"),
            (powershell_request(), "PowerShell command"),
        ] {
            mismatches.extend(on_reject_mismatches(request, title).await);
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// CC `onReject()` in WebFetch (`:112-113`), Skill (`:208-209`,
    /// `:227-228`) and the fallback (`:99-100`, `:118-119`).
    #[tokio::test]
    async fn the_prompt_dialogs_call_on_reject_where_cc_rejects() {
        let mut mismatches = Vec::new();
        for (request, title) in [
            (web_fetch_request(), "Fetch"),
            (skill_request(), "Use skill"),
            (custom_tool_request(), "Tool use"),
        ] {
            mismatches.extend(on_reject_mismatches(request, title).await);
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// CC `onReject()` in FilePermissionDialog's reject
    /// (`usePermissionHandler.ts:173-175`), for each file dialog.
    #[tokio::test]
    async fn the_file_dialogs_call_on_reject_where_cc_rejects() {
        let mut mismatches = Vec::new();
        for (request, title) in [
            (read_request(), "Read file"),
            (edit_request(), "Edit file"),
            (write_request(), "Create file"),
            (notebook_request(), "Edit notebook"),
        ] {
            mismatches.extend(on_reject_mismatches(request, title).await);
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// CC `onReject()` in AskUserQuestion's cancel (`:268-270`),
    /// EnterPlanMode (`:38-39`) and ExitPlanMode — the empty plan's No and
    /// cancel (`:803-805`, `:832-834`), then, once the session has a plan
    /// file, the plan view's No and cancel (`:673-677`, `:702-704`).
    #[tokio::test]
    async fn the_question_and_plan_dialogs_call_on_reject_where_cc_rejects() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::plans::clear_plans_directory_cache();
        let mut mismatches = Vec::new();
        for (request, title) in [
            (ask_user_question_request(), "Proceed?"),
            (enter_plan_request(), "Enter plan mode?"),
            (exit_plan_request(), "Exit plan mode?"),
        ] {
            mismatches.extend(on_reject_mismatches(request, title).await);
        }
        let plan_path = crate::utils::plans::get_plan_file_path(None);
        std::fs::create_dir_all(plan_path.parent().unwrap()).unwrap();
        std::fs::write(&plan_path, "## Plan\n- make the change").unwrap();
        mismatches.extend(on_reject_mismatches(exit_plan_request(), "Ready to code?").await);
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// The dialogs that kept a Ctrl+C reject of their own, which CC's never
    /// had: under Cometix's binding (Ctrl+C → `app:exit`, which no permission
    /// dialog takes) Ctrl+C now answers nothing in them, while a key bound to
    /// `app:interrupt` still reaches the dispatcher (CC :206-214).
    #[tokio::test]
    async fn ctrl_c_answers_nothing_in_the_tool_dialogs() {
        // ExitPlanMode's plan view, not its empty-plan one: the V2 dialog
        // reads the session's plan file.
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::plans::clear_plans_directory_cache();
        let plan_path = crate::utils::plans::get_plan_file_path(None);
        std::fs::create_dir_all(plan_path.parent().unwrap()).unwrap();
        std::fs::write(&plan_path, "## Plan\n- make the change").unwrap();
        for request in [
            bash_request(),
            powershell_request(),
            web_fetch_request(),
            enter_plan_request(),
            exit_plan_request(),
        ] {
            let tool = request.tool_name.clone();
            for (event, cancels) in [
                (modified_key(KeyCode::Char('c'), KeyModifiers::CONTROL), 0),
                (key(KeyCode::F(6)), 1),
            ] {
                let cancelled = Arc::new(Mutex::new(0usize));
                let answered = Arc::new(Mutex::new(Vec::<PermissionPromptChoice>::new()));
                let (cancel_recorder, answer_recorder) = (cancelled.clone(), answered.clone());
                drive_dialog_with(
                    element! {
                        ContextProvider(value: Context::owned(*theme::current())) {
                            PermissionRequest(
                                request: Some(request.clone()),
                                on_select_response: move |response: PermissionPromptResponse| {
                                    answer_recorder.lock().unwrap().push(response.choice)
                                },
                                on_cancel: move |_| *cancel_recorder.lock().unwrap() += 1,
                            )
                        }
                    }
                    .into_any(),
                    vec![event.clone()],
                    runtime_with_interrupt_key(),
                )
                .await;
                assert_eq!(*cancelled.lock().unwrap(), cancels, "{tool} {event:?}");
                assert!(answered.lock().unwrap().is_empty(), "{tool} {event:?}");
            }
        }
    }

    fn transcript_fixture_messages(count: usize) -> Vec<RenderableMessage> {
        let mut messages = vec![
            RenderableMessage::user("fixture-user", "please inspect permissions"),
            RenderableMessage::assistant_block(
                "fixture-assistant",
                crate::types::message::AssistantContent::Text(
                    "I will check this safely.".to_string(),
                ),
            ),
            RenderableMessage::assistant_block(
                "fixture-tool",
                crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("toolu".to_string()),
                        name: "Bash".to_string(),
                        input: serde_json::json!({"command": "echo permission-gated"}),
                    },
                ),
            ),
        ];
        while messages.len() < count {
            let idx = messages.len();
            messages.push(RenderableMessage::assistant_block(
                format!("fixture-text-{idx}"),
                crate::types::message::AssistantContent::Text(format!(
                    "fixture transcript row {idx}"
                )),
            ));
        }
        messages
    }

    #[test]
    fn permission_request_uses_natural_height() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                ContextProvider(value: Context::owned(store())) {
                    PermissionRequest(
                        request: Some(bash_request()),
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
            }
        }
        .render(Some(125));
        assert!(
            canvas.height() < 40,
            "permission request should stay natural-height"
        );
    }

    #[test]
    fn permission_explainer_gate_follows_global_config_mid_session() {
        use crate::utils::config::{GlobalConfig, replace_test_global_config};

        let render = || {
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ContextProvider(value: Context::owned(store())) {
                        PermissionRequest(
                            request: Some(bash_request()),
                            on_select: move |_| {},
                            on_cancel: move |_| {},
                        )
                    }
                }
            }
            .render(Some(125))
            .to_string()
        };

        // Startup-equivalent config: explainer enabled by default.
        let previous = replace_test_global_config(Some(GlobalConfig::default()));
        let enabled_canvas = render();

        // Mid-session `/config` flip: the gate must re-read the live config
        // (the old AppState snapshot stayed frozen until restart).
        replace_test_global_config(Some(GlobalConfig {
            permission_explainer_enabled: Some(false),
            ..GlobalConfig::default()
        }));
        let disabled_canvas = render();
        replace_test_global_config(previous);

        assert!(
            enabled_canvas.contains("ctrl+e to explain"),
            "default config keeps the explainer gate open; canvas=\n{enabled_canvas}"
        );
        assert!(
            !disabled_canvas.contains("ctrl+e"),
            "config opt-out must gate the explainer without a restart; canvas=\n{disabled_canvas}"
        );
    }

    #[test]
    fn permission_request_forwards_worker_badge_to_concrete_tool_ui() {
        let current_theme = *theme::current();
        let text = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                ContextProvider(value: Context::owned(store())) {
                    PermissionRequest(
                        request: Some(bash_request()),
                        worker_badge: Some(WorkerBadgeProps { name: "reviewer".to_string(), color: None }),
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
            }
        }
        .render(Some(125))
        .to_string();

        assert!(text.contains("@reviewer"), "canvas=\n{text}");
    }

    #[test]
    fn permission_request_stretches_to_wide_main_screen_parent() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                ContextProvider(value: Context::owned(store())) {
                    View(flex_direction: FlexDirection::Column, width: 240u32) {
                        PermissionRequest(
                            request: Some(bash_request()),
                            on_select: move |_| {},
                            on_cancel: move |_| {},
                        )
                    }
                }
            }
        }
        .render(Some(240));

        assert_eq!(canvas.width(), 240);
    }

    #[test]
    fn transcript_plus_permission_request_uses_terminal_width_root() {
        let current_theme = *theme::current();
        let messages = transcript_fixture_messages(3);

        let messages = Arc::new(messages);
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // `Messages` reads app state for the display preferences —
                // strict since P7.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column, width: 100pct) {
                            Messages(messages: Arc::clone(&messages), is_loading: false)
                            PermissionRequest(
                                request: Some(bash_request()),
                                on_select: move |_| {},
                                on_cancel: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
        .render(Some(125));
        assert!(
            canvas.height() < 120,
            "combined overlay should stay natural-height"
        );
    }

    #[test]
    fn transcript_plus_prompt_input_uses_terminal_width_root() {
        let current_theme = *theme::current();
        let messages = transcript_fixture_messages(12);

        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // PromptInput reads AppState and raises notifications, both
                // strict since P6 G2/G3a. This is a layout assertion, so
                // default state is the fixture.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new({
                        let messages = Arc::new(messages);
                        move || element! {
                            View(flex_direction: FlexDirection::Column, width: 100pct) {
                                Messages(messages: Arc::clone(&messages), is_loading: false)
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }
                        }.into_any()
                    }),
                )
            }
        }
        .render(Some(125));
        assert!(
            canvas.height() < 220,
            "prompt input should not add blank pages below transcript"
        );
    }

    #[test]
    fn transcript_loading_plus_prompt_input_uses_terminal_width_root() {
        let current_theme = *theme::current();
        let messages = transcript_fixture_messages(36);

        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new({
                        let messages = Arc::new(messages);
                        move || element! {
                            View(flex_direction: FlexDirection::Column, width: 100pct) {
                                Messages(messages: Arc::clone(&messages), is_loading: true)
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }
                        }.into_any()
                    }),
                )
            }
        }
        .render(Some(125));
        assert!(
            canvas.height() < 160,
            "loading prompt should not add blank pages below transcript"
        );
    }

    #[component]
    fn PromptLayoutProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut system = hooks.use_context_mut::<SystemContext>();
        let current_theme = *theme::current();
        let messages = transcript_fixture_messages(12);
        let (cols, rows) = hooks.use_terminal_size();
        if cols == 125 && rows == 41 {
            system.exit();
        }
        let layout_width = cols.max(1) as u32;

        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new({
                        let messages = Arc::new(messages);
                        move || element! {
                            View(flex_direction: FlexDirection::Column, width: layout_width) {
                                Messages(messages: Arc::clone(&messages), is_loading: false)
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }
                        }.into_any()
                    }),
                )
            }
        }
    }

    #[test]
    fn transcript_plus_prompt_input_mock_terminal_size_no_blank_pages() {
        let canvases = futures::executor::block_on(
            element!(PromptLayoutProbe)
                .mock_terminal_render_loop(MockTerminalConfig::default().with_size(125, 41))
                .collect::<Vec<_>>(),
        );
        let last = canvases
            .last()
            .expect("mock render should produce a canvas");
        assert!(
            last.height() < 220,
            "mock terminal prompt should not add blank pages below transcript"
        );
    }

    #[test]
    fn permission_request_delegates_bash_to_official_bash_permission_dialog() {
        let current_theme = *theme::current();
        let text = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                ContextProvider(value: Context::owned(store())) {
                    PermissionRequest(
                        request: Some(bash_request()),
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
            }
        }
        .render(Some(125))
        .to_string();

        assert!(text.contains("Bash command"), "canvas=\n{text}");
        assert!(text.contains("echo permission-gated"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don’t ask again for"),
            "Bash requests should use official BashPermissionRequest option copy; canvas=\n{text}"
        );
        assert!(
            text.contains("Yes, and don’t ask again for: echo permission-gated:*"),
            "Bash editable-prefix input should render its current value; canvas=\n{text}"
        );
        assert!(
            !text.contains("Yes, and don't ask again for echo permission-gated commands in"),
            "generic PermissionPrompt shell copy should not replace BashPermissionRequest; canvas=\n{text}"
        );
    }

    #[test]
    fn permission_request_projects_explicit_unsandboxed_bash_metadata() {
        struct ConfigGuard {
            config_dir: Option<EnvVarGuard>,
            root: std::path::PathBuf,
        }
        impl Drop for ConfigGuard {
            fn drop(&mut self) {
                drop(self.config_dir.take());
                crate::utils::settings::settings_cache::reset_settings_cache();
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-bash-permission-sandbox-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("settings.json"),
            r#"{"sandbox":{"enabled":true,"allowUnsandboxedCommands":true}}"#,
        )
        .unwrap();
        let _config = ConfigGuard {
            config_dir: Some(EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root)),
            root: root.clone(),
        };
        let _project = PinnedProjectDir::at(&root);
        // The sandbox metadata reads merged settings, cached process-wide
        // (`settings_cache.rs:10-12`), so an earlier reader pins the snapshot
        // taken before the `settings.json` written above existed.
        crate::utils::settings::settings_cache::reset_settings_cache();
        let mut request = bash_request();
        request.input["dangerouslyDisableSandbox"] = serde_json::Value::Bool(true);

        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(store())) {
                    PermissionRequest(
                        request: Some(request),
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
            }
        }
        .render(Some(125))
        .to_string();
        assert!(
            text.contains("Bash command (unsandboxed)"),
            "canvas=\n{text}"
        );
    }

    #[tokio::test]
    async fn permission_request_delegates_bash_sed_to_official_sed_edit_dialog() {
        let path = std::env::temp_dir().join(format!(
            "cometix-permission-sed-{}.txt",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, "hello old\n").unwrap();
        let command = format!("sed -i 's/old/new/' {}", path.display());
        let request = PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Bash".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: command.clone(),
            input: serde_json::json!({ "command": command }),
            call_input: None,
            rule: PermissionRuleValue::new("Bash", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        };
        let current_theme = *theme::current();
        let mut app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // The file dialog reads the permission context from AppState.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        PermissionRequest(
                            request: Some(request.clone()),
                            on_select: move |_| {},
                            on_cancel: move |_| {},
                        )
                    }.into_any()),
                )
            }
        };
        // The Sed child matches CC Suspense: its initial frame is empty while
        // readFile is pending. Mount and await the actual completed preview.
        use futures::StreamExt;
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(futures::stream::pending()).with_size(140, 40),
        ));
        eprintln!("waiting for the delegated preview's async read");
        let text = async {
            while let Some(frame) = frames.next().await {
                let text = frame.to_string();
                if text.contains("hello new") {
                    return text;
                }
            }
            panic!("Sed permission delegation ended before the async preview completed");
        }
        .await;
        let _ = std::fs::remove_file(&path);

        assert!(text.contains("Edit file"), "canvas=\n{text}");
        assert!(
            text.contains("Do you want to make this edit"),
            "canvas=\n{text}"
        );
        assert!(text.contains("hello old"), "canvas=\n{text}");
        assert!(text.contains("hello new"), "canvas=\n{text}");
        assert!(
            !text.contains("Bash command"),
            "sed branch should delegate away from generic Bash permission dialog; canvas=\n{text}"
        );
    }

    #[test]
    fn permission_request_delegates_powershell_to_official_powershell_permission_dialog() {
        let current_theme = *theme::current();
        let text = element! {
            // The dialog writes AppState (`usePermissionRequestLogging`).
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(current_theme)) {
                PermissionRequest(
                    request: Some(powershell_request()),
                    on_select: move |_| {},
                    on_cancel: move |_| {},
                )
            }
            }
        }
        .render(Some(125))
        .to_string();

        assert!(text.contains("PowerShell command"), "canvas=\n{text}");
        assert!(text.contains("Get-ChildItem"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don’t ask again for"),
            "PowerShell requests should use official PowerShellPermissionRequest option copy; canvas=\n{text}"
        );
        assert!(
            text.contains("Yes, and don’t ask again for: Get-ChildItem"),
            "PowerShell editable-prefix input should render its current value; canvas=\n{text}"
        );
        assert!(
            !text.contains("Yes, and don't ask again for Get-ChildItem commands in"),
            "generic PermissionPrompt shell copy should not replace PowerShellPermissionRequest; canvas=\n{text}"
        );
    }

    #[test]
    fn permission_request_delegates_webfetch_to_official_webfetch_permission_dialog() {
        let current_theme = *theme::current();
        let render = |verbose: bool| {
            element! {
                ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                ContextProvider(value: Context::owned(current_theme)) {
                    PermissionRequest(
                        request: Some(web_fetch_request()),
                        verbose: verbose,
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
                }
            }
            .render(Some(125))
            .to_string()
        };
        let text = render(false);

        assert!(text.contains("Fetch"), "canvas=\n{text}");
        // Re-derived 2026-08-26 (#134): `WebFetchPermissionRequest.tsx:120-129`
        // renders `WebFetchTool.renderToolUseMessage(input, { theme, verbose })`
        // with the forwarded PROP (`PermissionRequest.tsx:227`), and
        // `WebFetchTool/UI.tsx:14-20` returns the bare url unless verbose. The
        // old assertion encoded the port's hardcoded `verbose: true`.
        assert!(
            !text.contains("url: \"https://example.com/docs\""),
            "canvas=\n{text}"
        );
        let verbose_text = render(true);
        assert!(
            verbose_text.contains("url: \"https://example.com/docs\", prompt: \"summarize\""),
            "canvas=\n{verbose_text}"
        );
        assert!(
            text.contains("Do you want to allow Claude to fetch this content?"),
            "WebFetch requests should use official WebFetchPermissionRequest copy; canvas=\n{text}"
        );
        assert!(
            text.contains("Yes, and don't ask again for example.com"),
            "WebFetch domain option should be present; canvas=\n{text}"
        );
        assert!(
            !text.contains("Do you want to proceed?"),
            "generic PermissionPrompt should not replace WebFetchPermissionRequest; canvas=\n{text}"
        );
    }

    #[test]
    fn permission_request_delegates_ask_user_question_to_official_question_dialog() {
        let current_theme = *theme::current();
        let text = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                PermissionRequest(
                    request: Some(ask_user_question_request()),
                    on_select: move |_| {},
                    on_cancel: move |_| {},
                )
            }
        }
        .render(Some(125))
        .to_string();

        assert!(text.contains("Proceed?"), "canvas=\n{text}");
        assert!(text.contains("Yes"), "canvas=\n{text}");
        // CC select-input-option.tsx:341-345: the unfocused Other shows its
        // placeholder.
        assert!(text.contains("Type something."), "canvas=\n{text}");
        assert!(text.contains("Chat about this"), "canvas=\n{text}");
        assert!(
            !text.contains("Tool use"),
            "AskUserQuestion should not use fallback permission prompt; canvas=\n{text}"
        );
    }

    #[test]
    fn permission_request_delegates_file_tools_to_official_file_permission_dialogs() {
        let current_theme = *theme::current();
        let cases = vec![
            (read_request(), "Read file", "Read(/repo/src/main.rs"),
            (
                edit_request(),
                "Edit file",
                "Do you want to make this edit to lib.rs?",
            ),
            (
                write_request(),
                "Create file",
                "Do you want to create new.rs?",
            ),
            (
                notebook_request(),
                "Edit notebook",
                // Notebook diff mirrors CC Suspense `fallback={null}`; the
                // first retained frame still owns the title/question/footer.
                "Do you want to make this edit to demo.ipynb?",
            ),
        ];

        for (request, title, needle) in cases {
            // Only the FILE cases need the provider — write/notebook delegate to
            // dialogs that render the diff components, which read
            // `settings.syntax_highlighting_disabled`. Mounting it for all four
            // keeps the loop uniform; defaults are the fixture since every
            // assertion here is on title/question/footer copy.
            let text = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            PermissionRequest(
                                request: Some(request.clone()),
                                on_select: move |_| {},
                                on_cancel: move |_| {},
                            )
                        }.into_any()),
                    )
                }
            }
            .render(Some(125))
            .to_string();
            assert!(text.contains(title), "missing {title}; canvas=\n{text}");
            assert!(text.contains(needle), "missing {needle}; canvas=\n{text}");
            assert!(
                text.contains("Esc to cancel"),
                "file permission dialog footer should render; canvas=\n{text}"
            );
        }
    }

    #[test]
    fn permission_request_delegates_plan_mode_tools_to_official_plan_dialogs() {
        let current_theme = *theme::current();
        let enter = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                PermissionRequest(
                    request: Some(enter_plan_request()),
                    on_select: move |_| {},
                    on_cancel: move |_| {},
                )
            }
        }
        .render(Some(125))
        .to_string();
        assert!(enter.contains("Enter plan mode?"), "canvas=\n{enter}");
        assert!(enter.contains("Yes, enter plan mode"), "canvas=\n{enter}");

        // The V2 dialog reads the session's plan file and subscribes to the
        // permission context (`ExitPlanModePermissionRequest.tsx:206`, `:305`).
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::plans::clear_plans_directory_cache();
        let plan_path = crate::utils::plans::get_plan_file_path(None);
        std::fs::create_dir_all(plan_path.parent().unwrap()).unwrap();
        std::fs::write(&plan_path, "## Plan\n- make the change").unwrap();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        let exit = element! {
            ContextProvider(value: Context::owned(store)) {
                ContextProvider(value: Context::owned(current_theme)) {
                    PermissionRequest(
                        request: Some(exit_plan_request()),
                        on_select: move |_| {},
                        on_cancel: move |_| {},
                    )
                }
            }
        }
        .render(Some(125))
        .to_string();
        assert!(exit.contains("Ready to code?"), "canvas=\n{exit}");
        assert!(exit.contains("make the change"), "canvas=\n{exit}");
        assert!(exit.contains("Yes, auto-accept edits"), "canvas=\n{exit}");
    }

    #[test]
    fn permission_request_uses_official_fallback_for_unknown_tools() {
        let current_theme = *theme::current();
        let text = element! {
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(current_theme)) {
                PermissionRequest(
                    request: Some(custom_tool_request()),
                    on_select: move |_| {},
                    on_cancel: move |_| {},
                )
            }
            }
        }
        .render(Some(125))
        .to_string();

        assert!(text.contains("Tool use"), "canvas=\n{text}");
        assert!(text.contains("CustomTool(arg)"), "canvas=\n{text}");
        // Maps to: CC `PermissionRuleExplanation.tsx:91-97` — this request has
        // no `decisionReason`, so no rule sentence is rendered. It used to
        // quote `request.rule`, i.e. the current input, as if it were a
        // matched rule.
        assert!(!text.contains("Permission rule"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don't ask again for CustomTool commands in"),
            "fallback always-allow copy should render; canvas=\n{text}"
        );
    }
}
