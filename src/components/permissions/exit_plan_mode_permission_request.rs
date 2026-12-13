//! Maps to: CC
//! `components/permissions/ExitPlanModePermissionRequest/ExitPlanModePermissionRequest.tsx`.
//!
//! The plan-approval dialog: the plan (V2 reads the plan file), the shared
//! Select with the "No, keep planning" input row and pasted images, Ctrl+G to
//! edit the plan and Shift+Tab to approve with auto-accept edits, and the
//! empty-plan branch. The dialog answers as CC's `handleResponse` does —
//! writing the plan-exit and auto-mode state itself and handing up the
//! response `toolUseConfirm.onAllow`/`onReject` would get. With
//! `showClearContextOnPlanAccept`, a clear-context option comes first,
//! labelled with the context the asking message used; choosing it leaves the
//! plan in `AppState.initialMessage` for the REPL to start a new conversation
//! with, and rejects. An approval in the plan view names the session from the
//! plan (`autoNameSessionFromPlan`) — an unnamed one when the context is
//! kept, whatever its title when it is cleared; the empty plan's Yes names
//! nothing. A rejection's pasted images are resized as the API needs.
//!
//! Not here: Ultraplan (`feature('ULTRAPLAN')`, off in the build); the
//! fullscreen sticky footer; the `tengu_plan_exit` and
//! `tengu_plan_external_editor_used` events.

use super::permission_dialog::PermissionDialog;
use super::permission_rule_explanation::{PermissionRuleExplanation, PermissionRuleToolType};
use super::worker_badge::WorkerBadgeProps;
use crate::components::custom_select::{
    Select, SelectInputOptionData, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::markdown::Markdown;
use crate::components::prompt_input::input_paste::PastedContent;
use crate::tool::ToolPermissionContext;
use crate::tools::exit_plan_mode_tool::AllowedPrompt;
use crate::tools::exit_plan_mode_tool::constants::EXIT_PLAN_MODE_V2_TOOL_NAME;
use crate::types::permissions::{
    PermissionBehavior, PermissionContentBlock, PermissionMode, PermissionPromptChoice,
    PermissionPromptResponse, PermissionRequest as PermissionRequestData, PermissionRuleValue,
    PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::prompt_editor::{EditorResult, ExternalEditorRuntime};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Maps to: CC `ResponseValue` (`:106-114`) but `'ultraplan'`, which is built
/// off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseValue {
    YesBypassPermissions,
    YesAcceptEdits,
    YesAcceptEditsKeepContext,
    YesDefaultKeepContext,
    YesResumeAutoMode,
    YesAutoClearContext,
    No,
}

impl ResponseValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::YesBypassPermissions => "yes-bypass-permissions",
            Self::YesAcceptEdits => "yes-accept-edits",
            Self::YesAcceptEditsKeepContext => "yes-accept-edits-keep-context",
            Self::YesDefaultKeepContext => "yes-default-keep-context",
            Self::YesResumeAutoMode => "yes-resume-auto-mode",
            Self::YesAutoClearContext => "yes-auto-clear-context",
            Self::No => "no",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        [
            Self::YesBypassPermissions,
            Self::YesAcceptEdits,
            Self::YesAcceptEditsKeepContext,
            Self::YesDefaultKeepContext,
            Self::YesResumeAutoMode,
            Self::YesAutoClearContext,
            Self::No,
        ]
        .into_iter()
        .find(|candidate| candidate.as_str() == value)
    }
}

/// A plan-approval option (CC `OptionWithDescription<ResponseValue>`); the
/// "No" row is an input (`type: 'input'`) whose text is the plan feedback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanApprovalOption {
    pub label: String,
    pub value: ResponseValue,
    pub placeholder: Option<String>,
    pub description: Option<String>,
}

impl PlanApprovalOption {
    fn select(label: &str, value: ResponseValue) -> Self {
        Self {
            label: label.to_string(),
            value,
            placeholder: None,
            description: None,
        }
    }

    fn to_select_option(&self) -> SelectOptionData {
        SelectOptionData {
            label: self.label.clone(),
            description: self.description.clone(),
            dim_description: true,
            value: self.value.as_str().to_string(),
            disabled: false,
            input: self
                .placeholder
                .as_ref()
                .map(|placeholder| SelectInputOptionData {
                    placeholder: Some(placeholder.clone()),
                    value: String::new(),
                    initial_value: None,
                    show_label_with_value: false,
                    label_value_separator: None,
                    reset_cursor_on_update: false,
                }),
        }
    }
}

/// Maps to: CC `buildPlanApprovalOptions` (`:935-1012`) without Ultraplan
/// (built off): with `showClearContext`, the clear-context slot first, by
/// priority auto > bypass > edits and labelled with the context used; the
/// keep-context slot by the same priority, the manual option, and the "No"
/// input row.
pub fn build_plan_approval_options(
    show_clear_context: bool,
    used_percent: Option<u8>,
    is_auto_mode_available: Option<bool>,
    is_bypass_permissions_mode_available: bool,
) -> Vec<PlanApprovalOption> {
    let mut options = Vec::new();
    let used_label = used_percent.map_or(String::new(), |used| format!(" ({used}% used)"));
    if show_clear_context {
        let (label, value) = if feature_enabled(FeatureFlag::TranscriptClassifier)
            && is_auto_mode_available == Some(true)
        {
            (
                format!("Yes, clear context{used_label} and use auto mode"),
                ResponseValue::YesAutoClearContext,
            )
        } else if is_bypass_permissions_mode_available {
            (
                format!("Yes, clear context{used_label} and bypass permissions"),
                ResponseValue::YesBypassPermissions,
            )
        } else {
            (
                format!("Yes, clear context{used_label} and auto-accept edits"),
                ResponseValue::YesAcceptEdits,
            )
        };
        options.push(PlanApprovalOption::select(&label, value));
    }
    // Slot 2: keep-context with elevated mode (same priority: auto > bypass > edits).
    if feature_enabled(FeatureFlag::TranscriptClassifier) && is_auto_mode_available == Some(true) {
        options.push(PlanApprovalOption::select(
            "Yes, and use auto mode",
            ResponseValue::YesResumeAutoMode,
        ));
    } else if is_bypass_permissions_mode_available {
        options.push(PlanApprovalOption::select(
            "Yes, and bypass permissions",
            ResponseValue::YesAcceptEditsKeepContext,
        ));
    } else {
        options.push(PlanApprovalOption::select(
            "Yes, auto-accept edits",
            ResponseValue::YesAcceptEditsKeepContext,
        ));
    }
    options.push(PlanApprovalOption::select(
        "Yes, manually approve edits",
        ResponseValue::YesDefaultKeepContext,
    ));
    options.push(PlanApprovalOption {
        label: "No, keep planning".to_string(),
        value: ResponseValue::No,
        placeholder: Some("Tell Claude what to change".to_string()),
        description: Some("shift+tab to approve with this feedback".to_string()),
    });
    options
}

/// Maps to: CC `buildPermissionUpdates` (`:120-150`): the session mode, as
/// its external mode (`auto` becomes `default`), and with classifier
/// permissions on, a session allow rule per requested prompt.
pub fn build_permission_updates(
    mode: PermissionMode,
    allowed_prompts: Option<&[AllowedPrompt]>,
) -> Vec<PermissionUpdate> {
    let mut updates = vec![PermissionUpdate::SetMode {
        destination: PermissionUpdateDestination::Session,
        mode: crate::utils::permissions::permission_mode::permission_mode_from_string(
            crate::utils::permissions::permission_mode::to_external_permission_mode(mode),
        ),
    }];
    if crate::utils::permissions::bash_classifier::is_classifier_permissions_enabled()
        && let Some(prompts) = allowed_prompts.filter(|prompts| !prompts.is_empty())
    {
        updates.push(PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::Session,
            behavior: PermissionBehavior::Allow,
            rules: prompts
                .iter()
                .map(|prompt| {
                    PermissionRuleValue::new(
                        prompt.tool.clone(),
                        Some(
                            crate::utils::permissions::bash_classifier::create_prompt_rule_content(
                                &prompt.prompt,
                            ),
                        ),
                    )
                })
                .collect(),
        });
    }
    updates
}

/// Maps to: CC `getContextUsedPercent` (`:1014-1043`): the share of the
/// runtime model's context window the asking message's input used; `None`
/// without a usage.
fn get_context_used_percent(
    usage: Option<&crate::types::message::TokenUsage>,
    permission_mode: PermissionMode,
) -> Option<u8> {
    let usage = usage?;
    let runtime_model = crate::utils::model::model::get_runtime_main_loop_model(
        permission_mode,
        crate::utils::model::model::get_main_loop_model(),
        false,
    );
    let context_window_size = crate::utils::context::get_context_window_for_model(
        &runtime_model,
        &crate::bootstrap::state::get_sdk_betas().unwrap_or_default(),
    );
    // CC passes `input_tokens` and the two cache counts (`?? 0`) only.
    let input_usage = crate::types::message::TokenUsage {
        input_tokens: usage.input_tokens,
        cache_creation_input_tokens: usage.cache_creation_input_tokens,
        cache_read_input_tokens: usage.cache_read_input_tokens,
        ..Default::default()
    };
    crate::utils::context::calculate_context_percentages(Some(&input_usage), context_window_size).0
}

/// Maps to: CC `autoNameSessionFromPlan` (`:152-197`): "Auto-name the session
/// from the plan content when the user accepts a plan, if they haven't already
/// named it via /rename or --name. Fire-and-forget." Not with session
/// persistence off or `cleanupPeriodDays` 0; not when the session has a title,
/// unless the context is being cleared — "the current session is about to be
/// abandoned — its title … is irrelevant". The name comes from the plan's first
/// 1000 UTF-16 units — `generateSessionName` takes a conversation's last 1000,
/// but "plans front-load the goal" — a pair split at the boundary dropped
/// whole, as `session_title::tail_utf16` drops one, where JS keeps a lone
/// surrogate.
pub fn auto_name_session_from_plan(
    plan: &str,
    store: &crate::state::store::AppStore,
    is_clear_context: bool,
) {
    if crate::bootstrap::state::is_session_persistence_disabled()
        || crate::utils::settings::get_initial_settings().cleanup_period_days == Some(0)
    {
        return;
    }
    if !is_clear_context && has_current_session_title() {
        return;
    }
    let head = &plan[..crate::utils::cursor::utf16_offset_to_byte(plan, 1000)];
    #[cfg(test)]
    tests::AUTO_NAME_REQUESTS
        .lock()
        .unwrap()
        .push((head.to_string(), is_clear_context));
    let message = crate::types::message::Message::User(
        crate::utils::messages::create_user_message(head.to_string()),
    );
    // An answer is an input callback, on no agent's chain, so no async
    // context goes with it (PORTING A5).
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(runtime) => {
            runtime.spawn(name_session_from_plan(message, store.clone()));
        }
        None => crate::utils::log::log_error(crate::utils::log::LogError::new(
            "Process runtime unavailable for naming the session from the plan",
        )),
    }
}

/// CC `getCurrentSessionTitle(getSessionId())`, read by JS truthiness.
fn has_current_session_title() -> bool {
    use crate::utils::process_env::JsTruthy;
    crate::utils::session_storage::get_current_session_title(
        &crate::bootstrap::state::get_session_id(),
    )
    .truthy()
    .is_some()
}

/// The rest of CC's `autoNameSessionFromPlan` (`:172-196`): the generated
/// name, unless the session has a title by then, saved as the title and the
/// agent name of the session current at that moment — after a clear-context
/// approval the new one, which CC intends ("Do not 'fix' by capturing
/// sessionId once") — and shown on the prompt border
/// (`standaloneAgentContext.name`, unchanged when it already is the name). A
/// failed save is logged (`.catch(logError)`); `saveCustomTitle`'s and
/// `saveAgentName`'s `'auto'` source only goes to analytics.
async fn name_session_from_plan(
    message: crate::types::message::Message,
    store: crate::state::store::AppStore,
) {
    let name = crate::commands::rename::generate_session_name::generate_session_name(
        &[message],
        &crate::tool::AbortController::default(),
    )
    .await;
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        return;
    };
    if has_current_session_title() {
        return;
    }
    let session_id = crate::bootstrap::state::get_session_id();
    let full_path = crate::utils::session_storage::get_transcript_path(None);
    let saved =
        crate::utils::session_storage::save_custom_title(&session_id, &name, Some(&full_path))
            .and_then(|()| {
                crate::utils::session_storage::save_agent_name(&session_id, &name, Some(&full_path))
            });
    if let Err(error) = saved {
        crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
        return;
    }
    store.set_state(|prev| {
        if prev
            .standalone_agent_context
            .as_ref()
            .is_some_and(|context| context.name == name)
        {
            return crate::state::store::UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        let color = next
            .standalone_agent_context
            .as_ref()
            .and_then(|context| context.color.clone());
        next.standalone_agent_context =
            Some(crate::utils::session_restore::RestoredStandaloneAgentContext { name, color });
        crate::state::store::UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// CC `toolUseConfirm.input.allowedPrompts as AllowedPrompt[] | undefined`
/// (`:300-302`): the input's entries as given.
fn allowed_prompts_from_request(request: &PermissionRequestData) -> Option<Vec<AllowedPrompt>> {
    request
        .input
        .get("allowedPrompts")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(AllowedPrompt {
                        tool: item.get("tool")?.as_str()?.to_string(),
                        prompt: item.get("prompt")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "ExitPlanMode".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: PermissionRuleValue::new("ExitPlanMode", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: PermissionMode::Plan,
    }
}

/// Maps to: CC `:651-669`: each of the reject's image blocks through
/// `maybeResizeAndDownsampleImageBlock`. A failed resize fails the answer.
fn resize_image_blocks(
    blocks: &[PermissionContentBlock],
) -> Result<Vec<PermissionContentBlock>, crate::utils::image_resizer::ImageResizeError> {
    blocks
        .iter()
        .map(|block| {
            let PermissionContentBlock::Image { source } = block else {
                return Ok(block.clone());
            };
            let (resized, _dimensions) =
                crate::utils::image_resizer::maybe_resize_and_downsample_image_block(
                    serde_json::json!({
                        "type": "image",
                        "source": {
                            "type": source.kind,
                            "media_type": source.media_type,
                            "data": source.data,
                        },
                    }),
                )?;
            let field = |pointer: &str| {
                resized
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            Ok(PermissionContentBlock::Image {
                source: crate::types::permissions::PermissionMediaSource {
                    kind: field("/source/type"),
                    media_type: field("/source/media_type"),
                    data: field("/source/data"),
                },
            })
        })
        .collect()
}

/// The pasted images as image blocks (CC `:653-664`), as they were pasted;
/// the reject resizes them ([`resize_image_blocks`]).
fn permission_image_blocks(
    pasted_contents: &BTreeMap<usize, PastedContent>,
) -> Vec<PermissionContentBlock> {
    pasted_contents
        .values()
        .filter_map(|content| match content {
            PastedContent::Image {
                media_type,
                data: Some(data),
                ..
            } => Some(PermissionContentBlock::image_base64(
                media_type
                    .clone()
                    .unwrap_or_else(|| "image/png".to_string()),
                data.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// Maps to: CC `ExitPlanModePermissionRequest.tsx:255-274`.
fn cache_and_store_permission_image(id: usize, image: &crate::utils::image_paste::ClipboardImage) {
    let stored = crate::utils::image_store::PastedImageContent {
        id: id as u64,
        media_type: Some(image.media_type.clone()),
        data: Some(image.base64.clone()),
    };
    crate::utils::image_store::cache_image_path(&stored);
    std::thread::spawn(move || {
        let _ = crate::utils::image_store::store_image(&stored);
    });
}

/// The two places Ctrl+G edits (CC `:346-375`).
#[derive(Clone, Debug)]
enum EditRequest {
    /// V2: the plan file itself (`editFileInEditor(planFilePath)`).
    File(PathBuf),
    /// V1: the plan text (`editPromptInEditor(currentPlan)`).
    Prompt(String),
}

/// What `handleResponse` and `handleCancel` read, as of this render.
struct ResponseContext<'a> {
    store: &'a crate::state::store::AppStore,
    tool_permission_context: &'a ToolPermissionContext,
    plan_feedback: &'a str,
    current_plan: &'a str,
    plan_edited_locally: bool,
    is_v2: bool,
    allowed_prompts: Option<&'a [AllowedPrompt]>,
    image_blocks: Vec<PermissionContentBlock>,
}

/// CC `:441-451`, `:775-788`: leaving plan mode for anything but auto ends
/// the auto mode used during the plan and restores the permissions it
/// stripped.
fn end_auto_mode_used_during_plan(store: &crate::state::store::AppStore) {
    crate::utils::permissions::auto_mode_state::set_auto_mode_active(false);
    crate::bootstrap::state::set_needs_auto_mode_exit_attachment(true);
    store.replace_with(|state| {
        let mut context =
            crate::utils::permissions::permission_setup::restore_dangerous_permissions(
                &state.tool_permission_context,
            );
        context.pre_plan_mode = None;
        state.set_tool_permission_context(context);
    });
}

/// Maps to: CC `handleResponse` (`:390-680`) for the values this port
/// reaches. `None` is CC's early return: "No" with neither feedback nor an
/// image keeps the dialog up.
fn handle_response(
    value: ResponseValue,
    cx: &ResponseContext<'_>,
) -> Option<PermissionPromptResponse> {
    let trimmed_feedback = cx.plan_feedback.js_trim().to_string();
    let accept_feedback = (!trimmed_feedback.is_empty()).then(|| trimmed_feedback.clone());
    let has_images = !cx.image_blocks.is_empty();
    // CC `:427`: V2 with no local edit passes no plan; the tool reads the file.
    let updated_input = if cx.is_v2 && !cx.plan_edited_locally {
        serde_json::json!({})
    } else {
        serde_json::json!({ "plan": cx.current_plan })
    };
    let transcript_classifier = feature_enabled(FeatureFlag::TranscriptClassifier);
    let auto_mode_gate_enabled =
        crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled();

    // CC `:431-452`.
    if transcript_classifier {
        let going_to_auto = matches!(
            value,
            ResponseValue::YesResumeAutoMode | ResponseValue::YesAutoClearContext
        ) && auto_mode_gate_enabled;
        let auto_was_used_during_plan =
            crate::utils::permissions::auto_mode_state::is_auto_mode_active();
        if value != ResponseValue::No && !going_to_auto && auto_was_used_during_plan {
            end_auto_mode_used_during_plan(cx.store);
        }
    }

    // CC `:457-463`.
    let is_resume_auto_option = transcript_classifier && value == ResponseValue::YesResumeAutoMode;
    let is_keep_context_option = matches!(
        value,
        ResponseValue::YesAcceptEditsKeepContext | ResponseValue::YesDefaultKeepContext
    ) || is_resume_auto_option;
    // CC `:465-467`.
    if value != ResponseValue::No {
        auto_name_session_from_plan(cx.current_plan, cx.store, !is_keep_context_option);
    }

    // CC `:469-540`: a clear-context option leaves the plan for the REPL to
    // start a new conversation with (`AppState.initialMessage`) and rejects.
    if value != ResponseValue::No && !is_keep_context_option {
        let mode = match value {
            ResponseValue::YesBypassPermissions => PermissionMode::BypassPermissions,
            ResponseValue::YesAcceptEdits => PermissionMode::AcceptEdits,
            // "REPL's processInitialMessage handles stripDangerousPermissions
            // + mode, but does NOT set autoModeActive. Gate-off falls through
            // to 'default'."
            ResponseValue::YesAutoClearContext
                if transcript_classifier && auto_mode_gate_enabled =>
            {
                crate::utils::permissions::auto_mode_state::set_auto_mode_active(true);
                PermissionMode::Auto
            }
            _ => PermissionMode::Default,
        };
        // CC `:499-504`: the verification instruction is empty in this build
        // (`CLAUDE_CODE_VERIFY_PLAN` is compiled to `undefined`).
        // Captured before the REPL regenerates the session id.
        let transcript_hint = format!(
            "\n\nIf you need specific details from before exiting plan mode (like exact code snippets, error messages, or content you generated), read the full transcript at: {}",
            crate::utils::session_storage::get_transcript_path(None).display()
        );
        let team_hint = if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
            format!(
                "\n\nIf this plan can be broken down into multiple independent tasks, consider using the {} tool to create a team and parallelize the work.",
                crate::tools::team_create_tool::prompt::TEAM_CREATE_TOOL_NAME
            )
        } else {
            String::new()
        };
        let feedback_suffix = accept_feedback.as_ref().map_or(String::new(), |feedback| {
            format!("\n\nUser feedback on this plan: {feedback}")
        });
        let mut message = crate::utils::messages::create_user_message(format!(
            "Implement the following plan:\n\n{}{transcript_hint}{team_hint}{feedback_suffix}",
            cx.current_plan
        ));
        message.plan_content = Some(cx.current_plan.to_string());
        let allowed_prompts = cx.allowed_prompts.map(<[AllowedPrompt]>::to_vec);
        cx.store.replace_with(|state| {
            state.initial_message = Some(crate::state::app_state_store::InitialMessage {
                message,
                clear_context: Some(true),
                mode: Some(mode),
                allowed_prompts,
            });
        });
        crate::bootstrap::state::set_has_exited_plan_mode(true);
        // `onDone(); onReject(); toolUseConfirm.onReject()`: the reject
        // unblocks the query loop.
        return Some(handle_cancel());
    }

    let answer = |updates: Vec<PermissionUpdate>| {
        let response = PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
            .with_permission_updates(updates);
        let mut response = match &accept_feedback {
            Some(feedback) => response.with_feedback(feedback.clone()),
            None => response,
        };
        response.updated_input = Some(updated_input.clone());
        response
    };

    // CC `:545-573`.
    if transcript_classifier && value == ResponseValue::YesResumeAutoMode && auto_mode_gate_enabled
    {
        crate::bootstrap::state::set_has_exited_plan_mode(true);
        crate::bootstrap::state::set_needs_plan_mode_exit_attachment(true);
        crate::utils::permissions::auto_mode_state::set_auto_mode_active(true);
        cx.store.replace_with(|state| {
            let mut context = (*state.tool_permission_context).clone();
            context.mode = PermissionMode::Auto;
            context.pre_plan_mode = None;
            state.set_tool_permission_context(
                crate::utils::permissions::permission_setup::strip_dangerous_permissions_for_auto_mode(
                    &context,
                ),
            );
        });
        return Some(answer(Vec::new()));
    }

    // CC `:580-610`; the resume-auto option lands here when the auto-mode
    // gate closed after the dialog rendered.
    let keep_context_mode = match value {
        ResponseValue::YesAcceptEditsKeepContext => Some(
            if cx
                .tool_permission_context
                .is_bypass_permissions_mode_available
            {
                PermissionMode::BypassPermissions
            } else {
                PermissionMode::AcceptEdits
            },
        ),
        ResponseValue::YesDefaultKeepContext => Some(PermissionMode::Default),
        ResponseValue::YesResumeAutoMode if transcript_classifier => Some(PermissionMode::Default),
        // The clear-context values answered above.
        ResponseValue::YesBypassPermissions
        | ResponseValue::YesAcceptEdits
        | ResponseValue::YesAutoClearContext
        | ResponseValue::YesResumeAutoMode
        | ResponseValue::No => None,
    };
    if let Some(mode) = keep_context_mode {
        crate::bootstrap::state::set_has_exited_plan_mode(true);
        crate::bootstrap::state::set_needs_plan_mode_exit_attachment(true);
        return Some(answer(build_permission_updates(mode, cx.allowed_prompts)));
    }

    // CC `:639-679`.
    if value == ResponseValue::No {
        if trimmed_feedback.is_empty() && !has_images {
            // No feedback yet - user is still on the input field
            return None;
        }
        // A failed resize rejects `handleResponse`'s promise, which nothing
        // awaits (`onChange={handleResponse}`, `:899`): the dialog stays. CC
        // reports the unhandled rejection to its diagnostics log only
        // (`gracefulShutdown.ts:313-332`), which is not ported
        // (`utils/graceful_shutdown.rs`); no `logError`, unlike
        // AskUserQuestion's `.catch(logError)`.
        let Ok(image_blocks) = resize_image_blocks(&cx.image_blocks) else {
            return None;
        };
        let feedback = if trimmed_feedback.is_empty() {
            "(See attached image)".to_string()
        } else {
            trimmed_feedback
        };
        return Some(
            PermissionPromptResponse::new(PermissionPromptChoice::Deny)
                .with_feedback(feedback)
                .with_content_blocks(image_blocks),
        );
    }
    None
}

/// Maps to: CC `handleCancelRef.current` (`:693-705`) and the empty plan's
/// `onCancel` (`:824-835`): a reject with nothing attached.
fn handle_cancel() -> PermissionPromptResponse {
    PermissionPromptResponse::new(PermissionPromptChoice::Deny)
}

/// Maps to: CC `handleEmptyPlanResponse` (`:765-807`).
fn handle_empty_plan_response(
    approve: bool,
    store: &crate::state::store::AppStore,
) -> PermissionPromptResponse {
    if !approve {
        return handle_cancel();
    }
    if feature_enabled(FeatureFlag::TranscriptClassifier)
        && crate::utils::permissions::auto_mode_state::is_auto_mode_active()
    {
        end_auto_mode_used_during_plan(store);
    }
    crate::bootstrap::state::set_has_exited_plan_mode(true);
    crate::bootstrap::state::set_needs_plan_mode_exit_attachment(true);
    let mut response = PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
        .with_permission_updates(vec![PermissionUpdate::SetMode {
            destination: PermissionUpdateDestination::Session,
            mode: PermissionMode::Default,
        }]);
    response.updated_input = Some(serde_json::json!({}));
    response
}

/// CC `getExternalEditor()` shown through `toIDEDisplayName` (`:682-683`).
fn external_editor_display_name() -> Option<String> {
    let (program, args) = crate::utils::prompt_editor::external_editor_command()?;
    let editor = std::iter::once(program)
        .chain(args)
        .collect::<Vec<_>>()
        .join(" ");
    Some(crate::utils::ide::to_ide_display_name(Some(&editor)))
}

#[derive(Default, Props)]
pub struct ExitPlanModePermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// The answer, shaped as CC's `toolUseConfirm.onAllow`/`onReject` calls.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`: every reject
    /// here calls it first (`:672-678`, `:702-704`, `:803-805`, `:832-834`).
    pub on_reject: Handler<()>,
    /// Deterministic adapter seam for permission image-paste tests.
    pub clipboard_image_override: Option<crate::utils::image_paste::ClipboardImage>,
    /// CC `toolUseConfirm.assistantMessage.message.usage` (`:230`).
    pub assistant_message_usage: Option<crate::types::message::TokenUsage>,
}

/// Maps to: CC `ExitPlanModePermissionRequest` (`:199-932`).
#[component]
pub fn ExitPlanModePermissionRequest(
    props: &mut ExitPlanModePermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = props.request.clone().unwrap_or_else(default_request);
    // CC `:206-209`.
    let tool_permission_context = crate::state::app_state::use_app_state(&mut hooks, |state| {
        Arc::clone(&state.tool_permission_context)
    });
    let store = crate::state::app_state::use_app_state_store(&mut hooks);
    let notifications = crate::context::notifications::use_notifications(&mut hooks);
    // CC `:213-217`.
    let plan_feedback = hooks.use_state(String::new);
    let pasted_contents = hooks.use_state(BTreeMap::<usize, PastedContent>::new);
    let next_paste_id = hooks.use_state(|| 0usize);

    // CC `:219-220`.
    let show_clear_context = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.settings.show_clear_context_on_plan_accept
    })
    .unwrap_or(false);
    // CC `:230-253`.
    let mode = tool_permission_context.mode;
    let is_auto_mode_available = tool_permission_context.is_auto_mode_available;
    let is_bypass_permissions_mode_available =
        tool_permission_context.is_bypass_permissions_mode_available;
    let usage = props.assistant_message_usage.clone();
    let options = hooks.use_memo(
        || {
            build_plan_approval_options(
                show_clear_context,
                show_clear_context
                    .then(|| get_context_used_percent(usage.as_ref(), mode))
                    .flatten(),
                is_auto_mode_available,
                is_bypass_permissions_mode_available,
            )
        },
        (
            show_clear_context,
            props.assistant_message_usage.clone(),
            mode,
            is_auto_mode_available,
            is_bypass_permissions_mode_available,
        ),
    );
    let pasted_contents_snapshot = pasted_contents.read().clone();
    let image_blocks = permission_image_blocks(&pasted_contents_snapshot);
    let has_images = !image_blocks.is_empty();

    // CC `:293-306`: V2 is told apart by the tool's name, and reads its plan
    // from the plan file.
    let is_v2 = request.tool_name == EXIT_PLAN_MODE_V2_TOOL_NAME;
    let input_plan = (!is_v2)
        .then(|| {
            request
                .input
                .get("plan")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .flatten();
    let plan_file_path = is_v2.then(|| crate::utils::plans::get_plan_file_path(None));
    let allowed_prompts = allowed_prompts_from_request(&request);
    let raw_plan = input_plan
        .clone()
        .or_else(|| crate::utils::plans::get_plan(None));
    let is_empty = raw_plan
        .as_deref()
        .is_none_or(|plan| plan.js_trim().is_empty());

    // CC `:318-329`.
    let mut current_plan = hooks.use_state(|| {
        input_plan
            .clone()
            .filter(|plan| !plan.is_empty())
            .or_else(|| crate::utils::plans::get_plan(None))
            .unwrap_or_else(|| {
                "No plan found. Please write your plan to the plan file first.".to_string()
            })
    });
    let mut show_save_message = hooks.use_state(|| false);
    let mut plan_edited_locally = hooks.use_state(|| false);

    // CC `:331-337`: an effect on `showSaveMessage` hides it 5 s after it
    // turns on; setting it again while shown is the same value, which starts
    // no new timer. The editor result below signals only that turn.
    let save_message_shown = hooks.use_const(|| Arc::new(async_channel::unbounded::<()>()));
    let shown_receiver = save_message_shown.1.clone();
    hooks.use_future(async move {
        while let Ok(()) = shown_receiver.recv().await {
            futures_timer::Delay::new(Duration::from_secs(5)).await;
            show_save_message.set(false);
        }
    });

    // CC `:340-378`: the editor runs off the render; its result comes back
    // to the next one.
    let mut editor_result = hooks.use_state(|| Option::<EditorResult>::None);
    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    let editor_channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<EditRequest>()));
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok(edit) = editor_receiver.recv().await {
            let result = match (editor_runtime, edit) {
                (Some(runtime), EditRequest::File(path)) => runtime.edit_file(&path).await,
                (Some(runtime), EditRequest::Prompt(plan)) => runtime.edit_prompt(&plan).await,
                (None, _) => EditorResult {
                    content: None,
                    error: Some("External editor is unavailable".to_string()),
                },
            };
            editor_result.set(Some(result));
        }
    });
    let completed_editor = { editor_result.read().clone() };
    if let Some(result) = completed_editor {
        editor_result.set(None);
        if let Some(error) = result.error {
            let mut notifications = notifications.clone();
            notifications.add_notification(
                crate::context::notifications::Notification::text(
                    "external-editor-error",
                    error,
                    crate::context::notifications::NotificationPriority::High,
                )
                .with_color(crate::context::notifications::NotificationColor::Warning),
            );
        }
        if let Some(content) = result.content {
            let changed = content != *current_plan.read();
            // CC `:356-360` (V2): a read-back counts as saved even unchanged;
            // `:371-374` (V1): only a change does.
            if is_v2 || changed {
                if is_v2 && changed {
                    plan_edited_locally.set(true);
                }
                current_plan.set(content);
                if !show_save_message.get() {
                    show_save_message.set(true);
                    let _ = save_message_shown.0.try_send(());
                }
            }
        }
    }

    // The empty plan has its own two-option Select (CC `:818-836`); the hook
    // slots are the same either way.
    let select_options = if is_empty {
        vec![
            SelectOptionData {
                label: "Yes".to_string(),
                value: "yes".to_string(),
                ..Default::default()
            },
            SelectOptionData {
                label: "No".to_string(),
                value: "no".to_string(),
                ..Default::default()
            },
        ]
    } else {
        options
            .iter()
            .map(PlanApprovalOption::to_select_option)
            .collect()
    };
    let feedback_text = plan_feedback.read().clone();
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
                    is_input: option.input.is_some(),
                    input_has_value: option.input.is_some() && !feedback_text.js_trim().is_empty(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    let mut input_submitted = hooks.use_state(|| None::<String>);
    let mut input_cancelled = hooks.use_state(|| false);

    // CC `:848` `onKeyDown={handleKeyDown}` on the plan view's root Box: the
    // empty-plan view has none. Each key it acts on is its own request, so
    // both arriving in one read are both carried out.
    let mut edit_requested = hooks.use_state(|| false);
    let mut accept_edits_requested = hooks.use_state(|| false);
    hooks.use_terminal_events(move |event| {
        if is_empty {
            return;
        }
        let TerminalEvent::Key(KeyEvent {
            code,
            kind,
            modifiers,
            ..
        }) = event
        else {
            return;
        };
        if kind == KeyEventKind::Release {
            return;
        }
        match code {
            KeyCode::Char('g') if modifiers.contains(KeyModifiers::CONTROL) => {
                edit_requested.set(true);
            }
            KeyCode::BackTab => accept_edits_requested.set(true),
            _ => {}
        }
    });

    let submitted = input_submitted.read().clone();
    if submitted.is_some() {
        input_submitted.set(None);
    }
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled() || input_cancelled.get();
    if input_cancelled.get() {
        input_cancelled.set(false);
    }
    let accept_edits = accept_edits_requested.get();
    if accept_edits {
        accept_edits_requested.set(false);
    }
    if edit_requested.get() {
        edit_requested.set(false);
        // CC `:341-377`.
        let edit = match &plan_file_path {
            Some(path) => EditRequest::File(path.clone()),
            None => EditRequest::Prompt(current_plan.read().clone()),
        };
        let _ = editor_channel.0.try_send(edit);
    }

    let plan = current_plan.read().clone();
    // Each reject here is `onDone(); onReject(); toolUseConfirm.onReject(…)`.
    let answer = |response: PermissionPromptResponse| {
        if response.choice == PermissionPromptChoice::Deny {
            (props.on_reject)(());
        }
        (props.on_select)(response);
    };
    if is_empty {
        // CC `:823-835`.
        if let Some(value) = accepted {
            answer(handle_empty_plan_response(value == "yes", &store));
        } else if cancelled {
            answer(handle_cancel());
        }
    } else {
        let cx = ResponseContext {
            store: &store,
            tool_permission_context: &tool_permission_context,
            plan_feedback: &feedback_text,
            current_plan: &plan,
            plan_edited_locally: plan_edited_locally.get(),
            is_v2,
            allowed_prompts: allowed_prompts.as_deref(),
            image_blocks: image_blocks.clone(),
        };
        // One answer per render: a Select answer or cancel first, Shift+Tab
        // only without one (CC answers each key as it arrives).
        let response = if let Some(value) = accepted.as_deref().and_then(ResponseValue::from_value)
        {
            handle_response(value, &cx)
        } else if submitted.is_some() {
            // CC `select.tsx:787-799` (the default compact layout): an input row's Enter answers when it
            // has text or images and cancels when it has neither (the "No"
            // row sets no `allowEmptySubmitToCancel`).
            if !feedback_text.js_trim().is_empty() || has_images {
                handle_response(ResponseValue::No, &cx)
            } else {
                Some(handle_cancel())
            }
        } else if cancelled {
            Some(handle_cancel())
        } else if accept_edits {
            // CC `:381-386`.
            handle_response(
                if show_clear_context {
                    ResponseValue::YesAcceptEdits
                } else {
                    ResponseValue::YesAcceptEditsKeepContext
                },
                &cx,
            )
        } else {
            None
        };
        if let Some(response) = response {
            answer(response);
        }
    }

    let navigation = state.navigation.snapshot();
    let on_input_change = Handler::from(move |(_key, text): (String, String)| {
        // CC `onFeedbackChange: setPlanFeedback` (`:243`).
        let mut plan_feedback = plan_feedback;
        plan_feedback.set(text);
    });
    let on_input_submit = Handler::from(move |(key, _text): (String, String)| {
        let mut input_submitted = input_submitted;
        input_submitted.set(Some(key));
    });
    let on_cancel = Handler::from(move |()| {
        let mut input_cancelled = input_cancelled;
        input_cancelled.set(true);
    });
    let on_image_paste = Handler::from(move |image: crate::utils::image_paste::ClipboardImage| {
        let mut next_paste_id = next_paste_id;
        let mut pasted_contents = pasted_contents;
        let id = next_paste_id.get();
        next_paste_id.set(id + 1);
        cache_and_store_permission_image(id, &image);
        let mut next = pasted_contents.read().clone();
        next.insert(
            id,
            PastedContent::Image {
                id,
                media_type: Some(image.media_type),
                data: Some(image.base64),
                filename: Some("Pasted image".to_string()),
                dimensions: image.dimensions,
                source_path: None,
            },
        );
        pasted_contents.set(next);
    });
    let on_remove_image = Handler::from(move |id: usize| {
        let mut pasted_contents = pasted_contents;
        let mut next = pasted_contents.read().clone();
        next.remove(&id);
        pasted_contents.set(next);
    });

    if is_empty {
        return element! {
            PermissionDialog(
                color: Some(theme.plan_mode),
                title: "Exit plan mode?".to_string(),
                worker_badge: props.worker_badge.clone(),
            ) {
                View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32, margin_top: 1u32) {
                    Text(content: "Claude wants to exit plan mode".to_string(), wrap: TextWrap::Wrap)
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
        .into_any();
    }

    // CC `:878-889`.
    let requested_permissions = allowed_prompts.clone().filter(|prompts| {
        crate::utils::permissions::bash_classifier::is_classifier_permissions_enabled()
            && !prompts.is_empty()
    });
    // CC `:682-683`, `:911-929`.
    let editor_name = external_editor_display_name();
    let editor_footer = editor_name.map(|editor_name| {
        let mut editor = StyledSegment::new(editor_name);
        editor.styles.bold = Some(true);
        let mut segments = vec![StyledSegment::new("ctrl-g to edit in "), editor];
        if let Some(path) = &plan_file_path {
            segments.push(StyledSegment::new(format!(
                " · {}",
                crate::utils::file::get_display_path(&path.display().to_string())
            )));
        }
        segments
    });

    element! {
        View(flex_direction: FlexDirection::Column) {
            PermissionDialog(
                color: Some(theme.plan_mode),
                title: "Ready to code?".to_string(),
                inner_padding_x: Some(0u32),
                worker_badge: props.worker_badge.clone(),
            ) {
                View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    View(padding_left: 1u32, padding_right: 1u32, flex_direction: FlexDirection::Column) {
                        Text(content: "Here is Claude's plan:".to_string(), wrap: TextWrap::Wrap)
                    }
                    View(
                        border_style: BorderStyle::Dashed,
                        border_color: theme.subtle,
                        border_left: false,
                        border_right: false,
                        flex_direction: FlexDirection::Column,
                        padding_left: 1u32,
                        padding_right: 1u32,
                        margin_bottom: 1u32,
                        overflow: Overflow::Hidden,
                    ) {
                        Markdown(content: plan.clone())
                    }
                    View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32) {
                        PermissionRuleExplanation(
                            decision_reason: request.decision_reason.clone(),
                            tool_type: PermissionRuleToolType::Tool,
                            permission_mode: request.mode,
                        )
                        #(requested_permissions.map(|prompts| element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                Text(content: "Requested permissions:".to_string(), weight: Weight::Bold, wrap: TextWrap::Wrap)
                                #(prompts.iter().map(|prompt| element! {
                                    Text(
                                        content: format!(
                                            "  · {}({} {})",
                                            prompt.tool,
                                            crate::utils::permissions::bash_classifier::PROMPT_PREFIX,
                                            prompt.prompt
                                        ),
                                        color: theme.inactive,
                                        wrap: TextWrap::Wrap,
                                    )
                                }))
                            }
                        }))
                        Text(content: "Claude has written up a plan and is ready to execute. Would you like to proceed?".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                        View(margin_top: 1u32) {
                            Select(
                                options: select_options,
                                focused_index: navigation.focused_index().unwrap_or(0),
                                visible_from_index: navigation.visible_from_index,
                                visible_option_count: navigation.visible_option_count,
                                selected_value: state.committed_value(),
                                pasted_contents: pasted_contents_snapshot,
                                on_remove_image: on_remove_image,
                                on_image_paste: on_image_paste,
                                clipboard_image_override: props.clipboard_image_override.clone(),
                                on_input_change: on_input_change,
                                on_input_submit: on_input_submit,
                                on_cancel: on_cancel,
                            )
                        }
                    }
                }
            }
            #(editor_footer.map(|segments| element! {
                View(flex_direction: FlexDirection::Row, column_gap: 1u32, padding_left: 1u32, padding_right: 1u32, margin_top: 1u32) {
                    View {
                        Text(segments: Some(segments), color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                    #(show_save_message.get().then(|| element! {
                        View {
                            Text(
                                segments: Some(vec![
                                    StyledSegment::new(" · "),
                                    {
                                        let mut saved = StyledSegment::new(format!("{}Plan saved!", crate::constants::figures::figures().tick));
                                        saved.styles.color = Some(theme.success);
                                        saved
                                    },
                                ]),
                                color: theme.inactive,
                                wrap: TextWrap::Wrap,
                            )
                        }
                    }))
                }
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::Mutex;

    /// The plans `auto_name_session_from_plan` asked a name for (the head it
    /// sends) and whether the context was being cleared.
    pub(super) static AUTO_NAME_REQUESTS: std::sync::LazyLock<Mutex<Vec<(String, bool)>>> =
        std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

    fn auto_name_requests() -> Vec<(String, bool)> {
        std::mem::take(&mut *AUTO_NAME_REQUESTS.lock().unwrap())
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn modified_key(code: KeyCode, modifiers: KeyModifiers) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, code);
        event.modifiers = modifiers;
        TerminalEvent::Key(event)
    }

    fn chars(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|ch| key(KeyCode::Char(ch))).collect()
    }

    fn exit_request() -> PermissionRequestData {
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
            input: serde_json::json!({
                "allowedPrompts": [{"tool": "Bash", "prompt": "run tests"}]
            }),
            call_input: None,
            rule: PermissionRuleValue::new("ExitPlanMode", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Plan,
        }
    }

    /// An isolated config home whose session plan file holds `plan` (none
    /// when `None`), as `getPlan()` reads it.
    fn plan_home(
        plan: Option<&str>,
    ) -> (
        crate::utils::test_env::IsolatedModelOptions,
        crate::utils::test_env::TestEnvGuard<'static>,
    ) {
        let (home, lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::plans::clear_plans_directory_cache();
        if let Some(plan) = plan {
            let path = crate::utils::plans::get_plan_file_path(None);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, plan).unwrap();
        }
        (home, lock)
    }

    #[derive(Default, Props)]
    struct ExitPlanHarnessProps {
        bypass_available: bool,
        /// The store to mount under, for a test that reads it back; else one
        /// in plan mode with `bypass_available`.
        store: Option<crate::state::store::AppStore>,
        /// Provide the external-editor runtime (`$VISUAL` names the editor).
        with_editor: bool,
        sink: Option<Arc<Mutex<Vec<PermissionPromptResponse>>>>,
        clipboard_image: Option<crate::utils::image_paste::ClipboardImage>,
        /// The asking message's usage.
        usage: Option<crate::types::message::TokenUsage>,
    }

    /// A store in plan mode with `context` applied to its permission context.
    fn plan_store(
        context: impl FnOnce(&mut ToolPermissionContext),
    ) -> crate::state::store::AppStore {
        let mut state = crate::state::app_state_store::AppState::default();
        let permission_context = Arc::make_mut(&mut state.tool_permission_context);
        permission_context.mode = PermissionMode::Plan;
        context(permission_context);
        crate::state::store::AppStore::new(state, None)
    }

    /// Draws the store's overlays, the current notification's key and every
    /// answer (`Choice` or `Choice:feedback`); `sink` keeps the answers whole.
    #[component]
    fn ExitPlanHarness(
        props: &ExitPlanHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let bypass_available = props.bypass_available;
        let given_store = props.store.clone();
        let store = hooks.use_const(move || {
            given_store.unwrap_or_else(|| {
                plan_store(|context| {
                    context.is_bypass_permissions_mode_available = bypass_available;
                })
            })
        });
        let editor_runtime = ExternalEditorRuntime::new(hooks.use_app());
        let with_editor = props.with_editor;
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let calls = hooks.use_state(Vec::<String>::new);
        let snapshot = store.get();
        let overlays = {
            let mut overlays = snapshot.active_overlays.iter().cloned().collect::<Vec<_>>();
            overlays.sort();
            overlays.join(",")
        };
        let notification = snapshot
            .notifications
            .current
            .as_ref()
            .map(|notification| notification.key.clone())
            .unwrap_or_default();
        let shown = format!(
            "overlays=[{overlays}] notification=[{notification}] calls=[{}]",
            calls.read().join(",")
        );
        let sink = props.sink.clone();
        let dialog = element! {
            View(flex_direction: FlexDirection::Column) {
                ExitPlanModePermissionRequest(
                    request: Some(exit_request()),
                    clipboard_image_override: props.clipboard_image.clone(),
                    assistant_message_usage: props.usage.clone(),
                    on_select: move |response: PermissionPromptResponse| {
                        let mut calls = calls;
                        calls.write().push(match &response.feedback {
                            Some(feedback) => format!("{:?}:{feedback}", response.choice),
                            None => format!("{:?}", response.choice),
                        });
                        if let Some(sink) = &sink {
                            sink.lock().unwrap().push(response);
                        }
                    },
                )
                Text(content: shown)
            }
        }
        .into_any();
        let dialog = if with_editor {
            element! {
                ContextProvider(value: Context::owned(editor_runtime)) {
                    #(dialog)
                }
            }
            .into_any()
        } else {
            dialog
        };
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        #(dialog)
                    }
                }
            }
        }
    }

    /// What the harness drew: the end state (`settled.last()`) and the last
    /// frame, whose answer list also shows an answer repeated on exit.
    struct Played {
        settled: String,
        last: String,
    }

    fn harness(props: ExitPlanHarnessProps) -> AnyElement<'static> {
        element!(ExitPlanHarness(
            bypass_available: props.bypass_available,
            store: props.store,
            with_editor: props.with_editor,
            sink: props.sink,
            clipboard_image: props.clipboard_image,
            usage: props.usage,
        ))
        .into_any()
    }

    fn played(played: crate::utils::test_render::Played) -> Played {
        Played {
            settled: played.settled.last().expect("a frame").to_string(),
            last: played.frames.last().expect("a frame").to_string(),
        }
    }

    fn play(props: ExitPlanHarnessProps, batches: Vec<KeyBatch>) -> Played {
        played(play_keys(harness(props), (120, 40), batches))
    }

    /// The overlay is up: the dialog is ready for keys.
    fn ready(keys: Vec<TerminalEvent>) -> KeyBatch {
        KeyBatch::after("overlays=[select]", keys)
    }

    /// The process-wide plan-exit and auto-mode state, cleared before a
    /// test answers so what it reads afterwards is what the dialog wrote.
    fn clear_exit_state() {
        crate::bootstrap::state::set_has_exited_plan_mode(false);
        crate::bootstrap::state::set_needs_plan_mode_exit_attachment(false);
        crate::bootstrap::state::set_needs_auto_mode_exit_attachment(false);
        crate::utils::permissions::auto_mode_state::set_auto_mode_active(false);
    }

    /// `(hasExitedPlanMode, needsPlanModeExitAttachment)`.
    fn exit_state() -> (bool, bool) {
        (
            crate::bootstrap::state::has_exited_plan_mode_in_session(),
            crate::bootstrap::state::needs_plan_mode_exit_attachment(),
        )
    }

    fn session_mode(mode: PermissionMode) -> PermissionUpdate {
        PermissionUpdate::SetMode {
            destination: PermissionUpdateDestination::Session,
            mode,
        }
    }

    /// CC `:972-1009`: the keep-context slot by priority auto > bypass >
    /// edits, then the manual option and the "No" input row.
    #[test]
    fn build_plan_approval_options_matches_official_slots() {
        let labels = |options: Vec<PlanApprovalOption>| {
            options
                .into_iter()
                .map(|option| (option.label, option.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(build_plan_approval_options(false, None, Some(true), true)),
            vec![
                (
                    "Yes, and use auto mode".to_string(),
                    ResponseValue::YesResumeAutoMode
                ),
                (
                    "Yes, manually approve edits".to_string(),
                    ResponseValue::YesDefaultKeepContext
                ),
                ("No, keep planning".to_string(), ResponseValue::No),
            ]
        );
        assert_eq!(
            labels(build_plan_approval_options(false, None, None, true))[0],
            (
                "Yes, and bypass permissions".to_string(),
                ResponseValue::YesAcceptEditsKeepContext
            )
        );
        assert_eq!(
            labels(build_plan_approval_options(false, None, Some(false), false))[0],
            (
                "Yes, auto-accept edits".to_string(),
                ResponseValue::YesAcceptEditsKeepContext
            )
        );
        let no = build_plan_approval_options(false, None, None, false).remove(2);
        assert_eq!(
            no,
            PlanApprovalOption {
                label: "No, keep planning".to_string(),
                value: ResponseValue::No,
                placeholder: Some("Tell Claude what to change".to_string()),
                description: Some("shift+tab to approve with this feedback".to_string()),
            }
        );
    }

    /// CC `:951-970`: with `showClearContext` the clear-context option comes
    /// first, by the same priority, labelled with the context used when there
    /// is a percentage.
    #[test]
    fn build_plan_approval_options_puts_the_clear_context_slot_first() {
        let first = |options: Vec<PlanApprovalOption>| {
            let first = options.into_iter().next().unwrap();
            (first.label, first.value)
        };
        assert_eq!(
            first(build_plan_approval_options(
                true,
                Some(42),
                Some(true),
                true
            )),
            (
                "Yes, clear context (42% used) and use auto mode".to_string(),
                ResponseValue::YesAutoClearContext
            )
        );
        assert_eq!(
            first(build_plan_approval_options(true, Some(0), None, true)),
            (
                "Yes, clear context (0% used) and bypass permissions".to_string(),
                ResponseValue::YesBypassPermissions
            )
        );
        let options = build_plan_approval_options(true, None, None, false);
        assert_eq!(
            options
                .iter()
                .map(|option| option.value)
                .collect::<Vec<_>>(),
            vec![
                ResponseValue::YesAcceptEdits,
                ResponseValue::YesAcceptEditsKeepContext,
                ResponseValue::YesDefaultKeepContext,
                ResponseValue::No,
            ]
        );
        assert_eq!(options[0].label, "Yes, clear context and auto-accept edits");
    }

    /// CC `:1014-1043`: the input, cache creation and cache read tokens over
    /// the runtime model's window, rounded; output tokens do not count; no
    /// usage, no percentage.
    #[test]
    fn context_used_percent_counts_the_input_against_the_window() {
        let _env = crate::utils::test_env::IsolatedModelOptions::locked();
        let window = crate::utils::context::get_context_window_for_model(
            &crate::utils::model::model::get_runtime_main_loop_model(
                PermissionMode::Plan,
                crate::utils::model::model::get_main_loop_model(),
                false,
            ),
            &[],
        ) as u64;
        let usage = crate::types::message::TokenUsage {
            input_tokens: window / 10,
            cache_creation_input_tokens: window / 10,
            cache_read_input_tokens: window / 20,
            output_tokens: window,
            ..Default::default()
        };
        assert_eq!(
            get_context_used_percent(Some(&usage), PermissionMode::Plan),
            Some(25)
        );
        assert_eq!(get_context_used_percent(None, PermissionMode::Plan), None);
    }

    /// CC `:120-150`: the session mode as its external mode — `auto`
    /// becomes `default` — and, with classifier permissions off (an
    /// external build), no prompt rules.
    #[test]
    fn build_permission_updates_matches_official_external_mode() {
        let prompts = [AllowedPrompt {
            tool: "Bash".to_string(),
            prompt: "run tests".to_string(),
        }];
        assert!(!crate::utils::permissions::bash_classifier::is_classifier_permissions_enabled());
        assert_eq!(
            build_permission_updates(PermissionMode::AcceptEdits, Some(&prompts)),
            vec![session_mode(PermissionMode::AcceptEdits)]
        );
        assert_eq!(
            build_permission_updates(PermissionMode::Auto, None),
            vec![session_mode(PermissionMode::Default)]
        );
    }

    /// CC `:293-306`, `:850-909`: the V2 plan comes from the plan file; the
    /// options are the shared Select's, numbered under its overlay, the "No"
    /// row showing its placeholder (no `inlineDescriptions`) and the
    /// shift+tab hint; requested permissions show only with classifier
    /// permissions on.
    #[test]
    fn exit_plan_mode_renders_the_plan_file_and_the_shared_select() {
        let _home = plan_home(Some("## Plan\n- edit files"));
        let first = play(ExitPlanHarnessProps::default(), vec![ready(Vec::new())]);
        for line in [
            "Ready to code?",
            "Here is Claude's plan:",
            "edit files",
            "❯ 1. Yes, auto-accept edits",
            "2. Yes, manually approve edits",
            "3. Tell Claude what to change",
            "shift+tab to approve with this feedback",
        ] {
            assert!(
                first.settled.contains(line),
                "{line}\nframe=\n{}",
                first.settled
            );
        }
        assert!(
            !first.settled.contains("No, keep planning"),
            "frame=\n{}",
            first.settled
        );
        assert!(
            !first.settled.contains("Requested permissions:"),
            "frame=\n{}",
            first.settled
        );
        assert!(
            first.last.contains("overlays=[select]") && first.last.contains("calls=[]"),
            "frame=\n{}",
            first.last
        );
    }

    /// CC `:580-610`: a keep-context approval writes the plan-exit state
    /// and answers with the session mode — acceptEdits, or bypass when it
    /// is available — an empty input for V2 (the tool reads the file), and
    /// no feedback.
    #[test]
    fn exit_plan_mode_approval_sets_the_session_mode_and_the_exit_state() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let sink = Arc::new(Mutex::new(Vec::new()));
        let played = play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert!(
            played.last.contains("calls=[AllowOnce]"),
            "frame=\n{}",
            played.last
        );
        let answer = sink.lock().unwrap().remove(0);
        assert_eq!(
            answer.permission_updates,
            vec![session_mode(PermissionMode::AcceptEdits)]
        );
        assert_eq!(answer.updated_input, Some(serde_json::json!({})));
        assert!(crate::bootstrap::state::has_exited_plan_mode_in_session());
        assert!(crate::bootstrap::state::needs_plan_mode_exit_attachment());
        // CC `:465-467`: a keep-context approval names the session, the
        // context kept.
        assert_eq!(auto_name_requests(), vec![("Plan body".to_string(), false)]);

        let manual_sink = Arc::new(Mutex::new(Vec::new()));
        play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&manual_sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Char('2'))])],
        );
        assert_eq!(
            manual_sink.lock().unwrap()[0].permission_updates,
            vec![session_mode(PermissionMode::Default)]
        );

        let bypass_sink = Arc::new(Mutex::new(Vec::new()));
        let bypass = play(
            ExitPlanHarnessProps {
                bypass_available: true,
                sink: Some(Arc::clone(&bypass_sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert!(
            bypass.settled.contains("1. Yes, and bypass permissions"),
            "frame=\n{}",
            bypass.settled
        );
        assert_eq!(
            bypass_sink.lock().unwrap()[0].permission_updates,
            vec![session_mode(PermissionMode::BypassPermissions)]
        );
    }

    /// CC `:639-679`, `select.tsx:787-799`, `:693-705`: "No" with feedback
    /// rejects with it; Enter on the empty row cancels; Esc rejects with
    /// nothing.
    #[test]
    fn exit_plan_mode_rejects_with_feedback_or_cancels() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let to_no = || {
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
            ]
        };
        let mut typed = to_no();
        typed.push(KeyBatch::after("❯ 3.", chars("rev")));
        typed.push(KeyBatch::after("rev", vec![key(KeyCode::Enter)]));
        let feedback = play(ExitPlanHarnessProps::default(), typed);
        assert!(
            feedback.last.contains("calls=[Deny:rev]"),
            "frame=\n{}",
            feedback.last
        );

        let mut empty = to_no();
        empty.push(KeyBatch::after("❯ 3.", vec![key(KeyCode::Enter)]));
        let empty = play(ExitPlanHarnessProps::default(), empty);
        assert!(
            empty.last.contains("calls=[Deny]"),
            "frame=\n{}",
            empty.last
        );

        let esc = play(
            ExitPlanHarnessProps::default(),
            vec![ready(vec![key(KeyCode::Esc)])],
        );
        assert!(esc.last.contains("calls=[Deny]"), "frame=\n{}", esc.last);
        assert_eq!(exit_state(), (false, false), "a reject stays in plan mode");
        // CC `:465`: "no" names nothing.
        assert_eq!(auto_name_requests(), Vec::new());
    }

    /// Esc then Enter in one read on the "No" row with feedback typed: the
    /// Esc answers first, a reject with nothing, as CC's `onCancel` runs
    /// before the input's `onSubmit`; the submit's reject with the feedback
    /// comes after it, which the settled prompt ignores.
    #[test]
    fn exit_plan_mode_esc_and_enter_in_one_read_on_the_no_row_cancel_first() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let played = play(
            ExitPlanHarnessProps::default(),
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 3.", chars("rev")),
                KeyBatch::after("rev", vec![key(KeyCode::Esc), key(KeyCode::Enter)]),
            ],
        );
        assert!(
            played.last.contains("calls=[Deny,Deny:rev]"),
            "frame=\n{}",
            played.last
        );
    }

    /// CC `:380-386`, `:390-392`: Shift+Tab approves with auto-accept edits,
    /// carrying what was typed in the "No" row ("approve with this
    /// feedback").
    #[test]
    fn exit_plan_mode_shift_tab_approves_with_the_typed_feedback() {
        let _home = plan_home(Some("Plan body"));
        let sink = Arc::new(Mutex::new(Vec::new()));
        let played = play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&sink)),
                ..Default::default()
            },
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 3.", chars("also docs")),
                KeyBatch::after("also docs", vec![key(KeyCode::BackTab)]),
            ],
        );
        assert!(
            played.last.contains("calls=[AllowOnce:also docs]"),
            "frame=\n{}",
            played.last
        );
        assert_eq!(
            sink.lock().unwrap()[0].permission_updates,
            vec![session_mode(PermissionMode::AcceptEdits)]
        );
    }

    /// CC `:763-840`: with no plan, "Exit plan mode?" and a Yes/No Select;
    /// Yes writes the plan-exit state and sets the session mode to default
    /// with an empty input; No and Esc reject.
    #[test]
    fn exit_plan_mode_empty_plan_answers_through_its_own_select() {
        let _home = plan_home(None);
        clear_exit_state();
        let no = play(
            ExitPlanHarnessProps::default(),
            vec![ready(vec![key(KeyCode::Char('2'))])],
        );
        assert!(no.last.contains("calls=[Deny]"), "frame=\n{}", no.last);
        let esc = play(
            ExitPlanHarnessProps::default(),
            vec![ready(vec![key(KeyCode::Esc)])],
        );
        assert!(esc.last.contains("calls=[Deny]"), "frame=\n{}", esc.last);
        assert_eq!(exit_state(), (false, false), "a reject leaves plan mode");

        let sink = Arc::new(Mutex::new(Vec::new()));
        let yes = play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert!(
            yes.settled.contains("Exit plan mode?")
                && yes.settled.contains("Claude wants to exit plan mode"),
            "frame=\n{}",
            yes.settled
        );
        assert!(
            yes.last.contains("calls=[AllowOnce]"),
            "frame=\n{}",
            yes.last
        );
        let answer = sink.lock().unwrap().remove(0);
        assert_eq!(
            answer.permission_updates,
            vec![session_mode(PermissionMode::Default)]
        );
        assert_eq!(answer.updated_input, Some(serde_json::json!({})));
        assert_eq!(exit_state(), (true, true));
    }

    fn ctrl_g() -> TerminalEvent {
        modified_key(KeyCode::Char('g'), KeyModifiers::CONTROL)
    }

    /// A fake `$VISUAL`: a shell script running `body` with the file to edit
    /// as `$1`. `$VISUAL` must be set before the editor is first resolved
    /// (`external_editor_command` is resolved once per process, and nextest
    /// runs each test in its own).
    #[cfg(unix)]
    fn fake_editor(body: &str) -> (PathBuf, crate::utils::test_env::EnvVarGuard) {
        use std::os::unix::fs::PermissionsExt;
        let script = std::env::temp_dir().join(format!(
            "cometix-plan-editor-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&script, permissions).unwrap();
        let visual = crate::utils::test_env::EnvVarGuard::set("VISUAL", &script);
        (script, visual)
    }

    /// Mounts the harness with the editor runtime, sends Ctrl+G once the
    /// overlay is up, and returns the first frame after it that `holds`
    /// (`None` if the render loop ends first). After the terminal comes back
    /// from the editor the key path does not resume under the mock terminal,
    /// so no key can follow the edit (`play_keys` ends there); what the edit
    /// leads to is read from the frames. 300 columns keep the footer — the
    /// editor name, the plan file's temp path and "Plan saved!" — on one line.
    async fn frame_after_ctrl_g(holds: impl Fn(&str) -> bool) -> Option<String> {
        use futures::StreamExt as _;
        let (keys, events) = futures::channel::mpsc::unbounded();
        let mut app = element!(ExitPlanHarness(with_editor: true));
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(300, 40),
            ));
        let mut sent = false;
        eprintln!("waiting for: the overlay, then the frame after the edit");
        while let Some(frame) = frames.next().await {
            let text = frame.to_string();
            if !sent && text.contains("overlays=[select]") {
                keys.unbounded_send(ctrl_g()).expect("send Ctrl+G");
                sent = true;
            } else if sent && holds(&text) {
                return Some(text);
            }
        }
        None
    }

    /// CC `:348-354`: a failed V2 edit is a warning notification keyed
    /// `external-editor-error` (here the editor exits non-zero), and no
    /// "Plan saved!". Notification timers need the multi-thread runtime.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn exit_plan_mode_ctrl_g_reports_an_editor_failure_as_a_notification() {
        let _home = plan_home(Some("Plan body"));
        let (_script, _visual) = fake_editor("exit 1");
        let frame =
            frame_after_ctrl_g(|text| text.contains("notification=[external-editor-error]"))
                .await
                .expect("the editor failure notified");
        assert!(!frame.contains("Plan saved!"), "frame=\n{frame}");
        assert!(frame.contains("calls=[]"), "frame=\n{frame}");
    }

    /// CC `:346-360`, `:911-929`: Ctrl+G edits the plan file; a read-back
    /// shows "Plan saved!" in the footer, which names the editor and the
    /// plan file, even when nothing changed.
    #[cfg(unix)]
    #[test]
    fn exit_plan_mode_ctrl_g_saves_an_unchanged_plan() {
        let _home = plan_home(Some("Plan body"));
        let (_script, _visual) = fake_editor("exit 0");
        let frame =
            futures::executor::block_on(frame_after_ctrl_g(|text| text.contains("Plan saved!")))
                .expect("the read-back showed Plan saved!");
        assert!(frame.contains("Plan body"), "frame=\n{frame}");
        let compact = frame.split_whitespace().collect::<String>();
        let plan_path = crate::utils::file::get_display_path(
            &crate::utils::plans::get_plan_file_path(None)
                .display()
                .to_string(),
        )
        .split_whitespace()
        .collect::<String>();
        assert!(
            compact.contains("ctrl-gtoeditin") && compact.contains(&format!("·{plan_path}")),
            "frame=\n{frame}"
        );
    }

    /// CC `:356-360`: a changed read-back replaces the plan shown.
    #[cfg(unix)]
    #[test]
    fn exit_plan_mode_ctrl_g_edit_replaces_the_plan() {
        let _home = plan_home(Some("Plan body"));
        let (_script, _visual) = fake_editor("printf 'Edited plan\\n' > \"$1\"");
        let frame = futures::executor::block_on(frame_after_ctrl_g(|text| {
            text.contains("Edited plan") && text.contains("Plan saved!")
        }))
        .expect("the edited plan shown");
        assert!(!frame.contains("Plan body"), "frame=\n{frame}");
    }

    /// CC `:427`: V2 passes the plan only when it was edited locally.
    #[test]
    fn exit_plan_mode_approval_passes_the_plan_only_when_edited_locally() {
        let _home = plan_home(Some("Plan body"));
        let store = plan_store(|_| {});
        let context = ToolPermissionContext::default();
        let answer = |plan_edited_locally| {
            handle_response(
                ResponseValue::YesDefaultKeepContext,
                &ResponseContext {
                    store: &store,
                    tool_permission_context: &context,
                    plan_feedback: "",
                    current_plan: "Edited plan\n",
                    plan_edited_locally,
                    is_v2: true,
                    allowed_prompts: None,
                    image_blocks: Vec::new(),
                },
            )
            .expect("an approval")
            .updated_input
        };
        assert_eq!(answer(false), Some(serde_json::json!({})));
        assert_eq!(
            answer(true),
            Some(serde_json::json!({ "plan": "Edited plan\n" }))
        );
    }

    /// A dangerous allow rule auto mode strips (`permissionSetup.ts`
    /// `findDangerousClassifierPermissions`).
    fn python_rule() -> PermissionRuleValue {
        PermissionRuleValue::new("Bash", Some("python:*".to_string()))
    }

    fn allow_rules(store: &crate::state::store::AppStore) -> Vec<PermissionRuleValue> {
        store
            .get()
            .tool_permission_context
            .always_allow_rules
            .get(&crate::types::permissions::PermissionRuleSource::LocalSettings)
            .cloned()
            .unwrap_or_default()
    }

    /// CC `:575-590`: with the auto-mode gate closed after the dialog
    /// rendered, "Yes, and use auto mode" falls back to the default mode
    /// instead of leaving the row unanswered.
    #[test]
    fn exit_plan_mode_resume_auto_falls_back_to_default_with_the_gate_closed() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let _model = crate::utils::test_env::EnvVarGuard::set(
            "ANTHROPIC_MODEL",
            "claude-3-5-haiku-20241022",
        );
        assert!(!crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled());
        let sink = Arc::new(Mutex::new(Vec::new()));
        let played = play(
            ExitPlanHarnessProps {
                store: Some(plan_store(|context| {
                    context.is_auto_mode_available = Some(true);
                })),
                sink: Some(Arc::clone(&sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert!(
            played.settled.contains("1. Yes, and use auto mode"),
            "frame=\n{}",
            played.settled
        );
        assert_eq!(
            sink.lock().unwrap()[0].permission_updates,
            vec![session_mode(PermissionMode::Default)]
        );
        assert_eq!(exit_state(), (true, true));
        assert!(!crate::utils::permissions::auto_mode_state::is_auto_mode_active());
    }

    /// CC `:545-573`: with the gate open, "Yes, and use auto mode" turns
    /// auto mode on, sets the mode to auto with the dangerous rules
    /// stripped, and answers with no updates.
    #[test]
    fn exit_plan_mode_resume_auto_turns_auto_mode_on_with_the_gate_open() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let _model =
            crate::utils::test_env::EnvVarGuard::set("ANTHROPIC_MODEL", "claude-sonnet-4-6");
        assert!(crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled());
        let store = plan_store(|context| {
            context.is_auto_mode_available = Some(true);
            context.pre_plan_mode = Some(PermissionMode::Default);
            context.always_allow_rules.insert(
                crate::types::permissions::PermissionRuleSource::LocalSettings,
                vec![python_rule()],
            );
        });
        let sink = Arc::new(Mutex::new(Vec::new()));
        play(
            ExitPlanHarnessProps {
                store: Some(store.clone()),
                sink: Some(Arc::clone(&sink)),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        let answer = sink.lock().unwrap().remove(0);
        assert!(answer.permission_updates.is_empty() && answer.permission_updates_explicit);
        assert_eq!(exit_state(), (true, true));
        assert!(crate::utils::permissions::auto_mode_state::is_auto_mode_active());
        let context = store.get().tool_permission_context.clone();
        assert_eq!(context.mode, PermissionMode::Auto);
        assert_eq!(context.pre_plan_mode, None);
        assert!(allow_rules(&store).is_empty());
        assert!(
            context
                .stripped_dangerous_rules
                .as_ref()
                .is_some_and(|stripped| {
                    stripped
                        .get(&crate::types::permissions::PermissionRuleSource::LocalSettings)
                        .is_some_and(|rules| rules == &vec![python_rule()])
                })
        );
    }

    /// A plan-mode store with `showClearContextOnPlanAccept` on.
    fn clear_context_store(
        context: impl FnOnce(&mut ToolPermissionContext),
    ) -> crate::state::store::AppStore {
        let store = plan_store(context);
        store.replace_with(|state| {
            Arc::make_mut(&mut state.settings).show_clear_context_on_plan_accept = Some(true);
        });
        store
    }

    /// The text of the plan message a clear-context approval left.
    fn initial_message_text(store: &crate::state::store::AppStore) -> String {
        let initial = store
            .get()
            .initial_message
            .clone()
            .expect("an initial message");
        crate::utils::messages::get_content_text(&initial.message.content).unwrap()
    }

    crate::utils::test_env::audience_tests!(
        #[test]
        fn exit_plan_mode_clear_context_leaves_the_plan_for_the_repl_and_rejects
    );

    /// CC `:469-540`, `:219-253`: with the setting on, the clear-context
    /// option comes first, labelled with the context the asking message used
    /// (an all-zero usage, a mailbox row's, is 0%). Choosing it leaves the
    /// plan for the REPL — the implement-the-plan text with the transcript
    /// hint, the plan, `clearContext`, the mode and the requested prompts —
    /// sets only `hasExitedPlanMode`, and rejects.
    fn exit_plan_mode_clear_context_leaves_the_plan_for_the_repl_and_rejects(
        audience: crate::utils::build_profile::BuildAudience,
    ) {
        let _audience = crate::utils::test_env::AudienceOverrideGuard::set(audience);
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let store = clear_context_store(|_| {});
        let played = play(
            ExitPlanHarnessProps {
                store: Some(store.clone()),
                usage: Some(crate::types::message::TokenUsage::default()),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        for line in [
            "❯ 1. Yes, clear context (0% used) and auto-accept edits",
            "2. Yes, auto-accept edits",
            "3. Yes, manually approve edits",
        ] {
            assert!(
                played.settled.contains(line),
                "{line}\nframe=\n{}",
                played.settled
            );
        }
        assert!(
            played.last.contains("calls=[Deny]"),
            "frame=\n{}",
            played.last
        );
        let initial = store.get().initial_message.clone().unwrap();
        assert_eq!(initial.clear_context, Some(true));
        assert_eq!(initial.mode, Some(PermissionMode::AcceptEdits));
        assert_eq!(
            initial.allowed_prompts,
            Some(vec![AllowedPrompt {
                tool: "Bash".to_string(),
                prompt: "run tests".to_string(),
            }])
        );
        assert_eq!(initial.message.plan_content.as_deref(), Some("Plan body"));
        // Internal builds have agent swarms on, so the team hint follows.
        let team_hint = if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
            TEAM_HINT
        } else {
            ""
        };
        assert_eq!(
            initial_message_text(&store),
            format!(
                "Implement the following plan:\n\nPlan body\n\nIf you need specific details from before exiting plan mode (like exact code snippets, error messages, or content you generated), read the full transcript at: {}{team_hint}",
                crate::utils::session_storage::get_transcript_path(None).display()
            )
        );
        assert_eq!(exit_state(), (true, false));
        // CC `:465-467`: the session is named with the context being cleared.
        assert_eq!(auto_name_requests(), vec![("Plan body".to_string(), true)]);
    }

    /// CC `:510-512`.
    const TEAM_HINT: &str = "\n\nIf this plan can be broken down into multiple independent tasks, consider using the TeamCreate tool to create a team and parallelize the work.";

    /// CC `:381-386`: with the setting on, Shift+Tab is the clear-context
    /// auto-accept option, and the typed feedback ends the plan message
    /// (`:514-516`), after the team hint agent swarms add (`:510-512`); with
    /// bypass available the option bypasses permissions.
    #[test]
    fn exit_plan_mode_clear_context_takes_shift_tab_feedback_and_bypass() {
        let _home = plan_home(Some("Plan body"));
        let _teams =
            crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        assert!(crate::utils::agent_swarms_enabled::is_agent_swarms_enabled());
        clear_exit_state();
        let store = clear_context_store(|_| {});
        let mut keys = vec![ready(vec![key(KeyCode::Up)])];
        keys.push(KeyBatch::after("❯ 4.", chars("add tests")));
        keys.push(KeyBatch::after("add tests", vec![key(KeyCode::BackTab)]));
        let played = play(
            ExitPlanHarnessProps {
                store: Some(store.clone()),
                ..Default::default()
            },
            keys,
        );
        assert!(
            played.last.contains("calls=[Deny]"),
            "frame=\n{}",
            played.last
        );
        assert_eq!(
            store.get().initial_message.as_ref().unwrap().mode,
            Some(PermissionMode::AcceptEdits)
        );
        assert!(
            initial_message_text(&store).ends_with(&format!(
                "{TEAM_HINT}\n\nUser feedback on this plan: add tests"
            )),
            "{}",
            initial_message_text(&store)
        );

        let bypass = clear_context_store(|context| {
            context.is_bypass_permissions_mode_available = true;
        });
        let played = play(
            ExitPlanHarnessProps {
                store: Some(bypass.clone()),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert!(
            played
                .settled
                .contains("1. Yes, clear context and bypass permissions"),
            "frame=\n{}",
            played.settled
        );
        assert_eq!(
            bypass.get().initial_message.as_ref().unwrap().mode,
            Some(PermissionMode::BypassPermissions)
        );
    }

    /// CC `:476-485`: "Yes, clear context and use auto mode" turns auto mode
    /// on and leaves the auto mode for the REPL with the gate open; with the
    /// gate closed it falls through to default.
    #[test]
    fn exit_plan_mode_clear_context_auto_follows_the_gate() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let open = clear_context_store(|context| context.is_auto_mode_available = Some(true));
        {
            let _model =
                crate::utils::test_env::EnvVarGuard::set("ANTHROPIC_MODEL", "claude-sonnet-4-6");
            assert!(crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled());
            let played = play(
                ExitPlanHarnessProps {
                    store: Some(open.clone()),
                    ..Default::default()
                },
                vec![ready(vec![key(KeyCode::Enter)])],
            );
            assert!(
                played
                    .settled
                    .contains("1. Yes, clear context and use auto mode"),
                "frame=\n{}",
                played.settled
            );
        }
        assert_eq!(
            open.get().initial_message.as_ref().unwrap().mode,
            Some(PermissionMode::Auto)
        );
        assert!(crate::utils::permissions::auto_mode_state::is_auto_mode_active());

        clear_exit_state();
        let closed = clear_context_store(|context| context.is_auto_mode_available = Some(true));
        let _model = crate::utils::test_env::EnvVarGuard::set(
            "ANTHROPIC_MODEL",
            "claude-3-5-haiku-20241022",
        );
        assert!(!crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled());
        play(
            ExitPlanHarnessProps {
                store: Some(closed.clone()),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert_eq!(
            closed.get().initial_message.as_ref().unwrap().mode,
            Some(PermissionMode::Default)
        );
        assert!(!crate::utils::permissions::auto_mode_state::is_auto_mode_active());
    }

    /// The store of a plan entered from auto mode: auto active, the
    /// dangerous rule stripped and kept aside.
    fn store_after_auto_during_plan() -> crate::state::store::AppStore {
        crate::utils::permissions::auto_mode_state::set_auto_mode_active(true);
        plan_store(|context| {
            context.pre_plan_mode = Some(PermissionMode::Auto);
            context.stripped_dangerous_rules = Some(std::collections::HashMap::from([(
                crate::types::permissions::PermissionRuleSource::LocalSettings,
                vec![python_rule()],
            )]));
        })
    }

    fn assert_auto_mode_ended(store: &crate::state::store::AppStore) {
        assert!(!crate::utils::permissions::auto_mode_state::is_auto_mode_active());
        assert!(crate::bootstrap::state::needs_auto_mode_exit_attachment());
        let context = store.get().tool_permission_context.clone();
        assert_eq!(context.pre_plan_mode, None);
        assert_eq!(context.stripped_dangerous_rules, None);
        assert_eq!(allow_rules(store), vec![python_rule()]);
    }

    /// CC `:431-452`: approving a plan for anything but auto, after auto
    /// mode was used during it, turns auto off, flags its exit and restores
    /// the stripped rules.
    #[test]
    fn exit_plan_mode_approval_ends_auto_mode_used_during_the_plan() {
        let _home = plan_home(Some("Plan body"));
        clear_exit_state();
        let store = store_after_auto_during_plan();
        play(
            ExitPlanHarnessProps {
                store: Some(store.clone()),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert_auto_mode_ended(&store);
    }

    /// CC `:774-788`: the empty plan's Yes does the same.
    #[test]
    fn exit_plan_mode_empty_plan_yes_ends_auto_mode_used_during_the_plan() {
        let _home = plan_home(None);
        clear_exit_state();
        let store = store_after_auto_during_plan();
        play(
            ExitPlanHarnessProps {
                store: Some(store.clone()),
                ..Default::default()
            },
            vec![ready(vec![key(KeyCode::Enter)])],
        );
        assert_auto_mode_ended(&store);
    }

    /// CC `:653-678`: a pasted image goes with the reject, as
    /// "(See attached image)" when nothing was typed. These bytes are no
    /// image the resizer can decode, so its fallback passes them through
    /// with the type their bytes show — png when they show none
    /// (`detectImageFormatFromBuffer`).
    #[test]
    fn exit_plan_mode_rejects_with_a_pasted_image() {
        let _home = plan_home(Some("Plan body"));
        let sink = Arc::new(Mutex::new(Vec::new()));
        let played = play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&sink)),
                clipboard_image: Some(crate::utils::image_paste::ClipboardImage {
                    base64: "BBBB".to_string(),
                    media_type: "image/jpeg".to_string(),
                    dimensions: None,
                }),
                ..Default::default()
            },
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after(
                    "❯ 3.",
                    vec![modified_key(KeyCode::Char('v'), KeyModifiers::CONTROL)],
                ),
                // The clipboard is read on a thread and the image attaches a
                // render later (CC `select-input-option.tsx:150-166` awaits
                // it too), so Enter waits for its reference to show.
                KeyBatch::after("[Image #0]", vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            played.last.contains("calls=[Deny:(See attached image)]"),
            "frame=\n{}",
            played.last
        );
        let answer = sink.lock().unwrap().remove(0);
        assert!(matches!(
            answer.content_blocks.as_slice(),
            [PermissionContentBlock::Image { source }]
                if source.media_type == "image/png" && source.data == "BBBB"
        ));
    }

    /// Pastes `image` into the "No" row and submits it.
    fn reject_with_pasted_image(
        image: crate::utils::image_paste::ClipboardImage,
    ) -> (Played, Vec<PermissionPromptResponse>) {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let played = play(
            ExitPlanHarnessProps {
                sink: Some(Arc::clone(&sink)),
                clipboard_image: Some(image),
                ..Default::default()
            },
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after(
                    "❯ 3.",
                    vec![modified_key(KeyCode::Char('v'), KeyModifiers::CONTROL)],
                ),
                KeyBatch::after("[Image #0]", vec![key(KeyCode::Enter)]),
            ],
        );
        let answers = std::mem::take(&mut *sink.lock().unwrap());
        (played, answers)
    }

    /// CC `:651-669`: a rejected image goes through
    /// `maybeResizeAndDownsampleImageBlock` — one wider than the API takes
    /// comes back within it.
    #[test]
    fn exit_plan_mode_resizes_a_rejected_image() {
        let _home = plan_home(Some("Plan body"));
        let width = crate::constants::api_limits::IMAGE_MAX_WIDTH + 500;
        let (played, answers) =
            reject_with_pasted_image(crate::utils::image_paste::ClipboardImage {
                base64: crate::utils::image_resizer::png_base64(width, 10),
                media_type: "image/png".to_string(),
                dimensions: None,
            });
        assert!(
            played.last.contains("calls=[Deny:(See attached image)]"),
            "frame=\n{}",
            played.last
        );
        let [PermissionContentBlock::Image { source }] = answers[0].content_blocks.as_slice()
        else {
            panic!("{:?}", answers[0].content_blocks);
        };
        let bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &source.data)
                .unwrap();
        let image = image::load_from_memory(&bytes).unwrap();
        assert!(
            image.width() <= crate::constants::api_limits::IMAGE_MAX_WIDTH,
            "{}x{}",
            image.width(),
            image.height()
        );
    }

    /// CC: a failed resize rejects `handleResponse`'s promise, which nothing
    /// awaits (`:899`), so nothing answers and the dialog stays.
    #[test]
    fn exit_plan_mode_keeps_the_dialog_when_a_rejected_image_fails_to_resize() {
        let _home = plan_home(Some("Plan body"));
        let (played, answers) =
            reject_with_pasted_image(crate::utils::image_paste::ClipboardImage {
                base64: String::new(),
                media_type: "image/png".to_string(),
                dimensions: None,
            });
        assert!(answers.is_empty(), "{answers:?}");
        assert!(
            played.last.contains("Ready to code?") && played.last.contains("calls=[]"),
            "frame=\n{}",
            played.last
        );
    }

    /// CC `:174-177`: the plan's first 1000 UTF-16 units are sent — a pair
    /// split at the boundary dropped whole.
    #[test]
    fn auto_name_session_from_plan_sends_the_plans_first_1000_units() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        crate::utils::session_storage::set_current_session_metadata_for_test(
            None, None, None, None,
        );
        auto_name_session_from_plan("Plan body", &store, false);
        assert_eq!(auto_name_requests(), vec![("Plan body".to_string(), false)]);
        auto_name_session_from_plan(&"é".repeat(1200), &store, true);
        assert_eq!(auto_name_requests(), vec![("é".repeat(1000), true)]);
        auto_name_session_from_plan(&format!("{}😀tail", "é".repeat(999)), &store, false);
        assert_eq!(auto_name_requests(), vec![("é".repeat(999), false)]);
    }

    /// CC `:168-171`: a titled session is named only when its context is
    /// being cleared.
    #[test]
    fn auto_name_session_from_plan_names_a_titled_session_only_when_clearing() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        crate::utils::session_storage::set_current_session_metadata_for_test(
            Some("Named"),
            None,
            None,
            None,
        );
        auto_name_session_from_plan("Plan body", &store, false);
        let kept = auto_name_requests();
        auto_name_session_from_plan("Plan body", &store, true);
        let cleared = auto_name_requests();
        crate::utils::session_storage::set_current_session_metadata_for_test(
            None, None, None, None,
        );
        assert_eq!(kept, Vec::new());
        assert_eq!(cleared, vec![("Plan body".to_string(), true)]);
    }

    /// CC `:171` `if (!isClearContext && getCurrentSessionTitle(…))`: an
    /// empty title is falsy, no title.
    #[test]
    fn auto_name_session_from_plan_takes_an_empty_title_for_none() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        crate::utils::session_storage::set_current_session_metadata_for_test(
            Some(""),
            None,
            None,
            None,
        );
        auto_name_session_from_plan("Plan body", &store, false);
        let requests = auto_name_requests();
        crate::utils::session_storage::set_current_session_metadata_for_test(
            None, None, None, None,
        );
        assert_eq!(requests, vec![("Plan body".to_string(), false)]);
    }

    /// CC `:162-167`: nothing with session persistence off.
    #[test]
    fn auto_name_session_from_plan_skips_with_persistence_off() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        crate::bootstrap::state::set_session_persistence_disabled(true);
        auto_name_session_from_plan("Plan body", &store, true);
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert_eq!(auto_name_requests(), Vec::new());
    }

    /// CC `:162-164`: nothing with `cleanupPeriodDays` 0.
    #[test]
    fn auto_name_session_from_plan_skips_with_cleanup_period_zero() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _home = crate::utils::test_env::IsolatedModelOptions::new(
            serde_json::json!({ "cleanupPeriodDays": 0 }),
        );
        let store = crate::state::store::AppStore::new(Default::default(), None);
        auto_name_session_from_plan("Plan body", &store, true);
        assert_eq!(auto_name_requests(), Vec::new());
    }

    /// What naming the session from a plan left.
    struct PlanNaming {
        title: Option<String>,
        agent_name: Option<String>,
        transcript: String,
        border: Option<crate::utils::session_restore::RestoredStandaloneAgentContext>,
        requests: Vec<String>,
    }

    /// Runs `name_session_from_plan` against a local API answering `reply`,
    /// in a fresh session titled `title`, the prompt border showing "old" in
    /// blue.
    fn name_from_plan(title: Option<&str>, reply: &str) -> PlanNaming {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        // The transcript is written only with session writes on.
        let _writes = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        // The name arrives through the non-streaming fallback (below), which
        // this variable turns off (`claude.ts:2470-2474`).
        let _fallback =
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK");
        let api = crate::utils::test_env::LocalApi::answering_with_text(reply);
        let previous = (
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
        );
        let session_id = uuid::Uuid::new_v4().to_string();
        let project = std::env::temp_dir().join(format!("cometix-plan-name-{session_id}"));
        std::fs::create_dir_all(&project).unwrap();
        crate::bootstrap::state::switch_session(session_id, Some(project.clone()));
        crate::utils::session_storage::set_current_session_metadata_for_test(
            title, None, None, None,
        );
        let mut state = crate::state::app_state_store::AppState::default();
        state.standalone_agent_context = Some(
            crate::utils::session_restore::RestoredStandaloneAgentContext {
                name: "old".to_string(),
                color: Some("blue".to_string()),
            },
        );
        let store = crate::state::store::AppStore::new(state, None);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(name_session_from_plan(
                crate::types::message::Message::User(crate::utils::messages::create_user_message(
                    "Plan body".to_string(),
                )),
                store.clone(),
            ));
        let metadata = crate::utils::session_storage::get_current_session_metadata();
        let naming = PlanNaming {
            title: metadata.custom_title,
            agent_name: metadata.agent_name,
            transcript: std::fs::read_to_string(
                crate::utils::session_storage::get_transcript_path(None),
            )
            .unwrap_or_default(),
            border: store.get().standalone_agent_context.clone(),
            requests: api.requests(),
        };
        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous.0, previous.1);
        let _ = std::fs::remove_dir_all(&project);
        naming
    }

    /// CC `:178-195`: the name becomes the session's title and agent name, in
    /// its transcript, and the prompt border's name, its color kept.
    #[test]
    fn naming_the_session_from_the_plan_saves_the_title_and_the_agent_name() {
        let naming = name_from_plan(None, r#"{"name":"plan-name"}"#);
        assert_eq!(naming.title.as_deref(), Some("plan-name"));
        assert_eq!(naming.agent_name.as_deref(), Some("plan-name"));
        assert!(
            naming.transcript.contains(r#""type":"custom-title""#)
                && naming.transcript.contains(r#""type":"agent-name""#),
            "{}",
            naming.transcript
        );
        assert_eq!(
            naming.border,
            Some(
                crate::utils::session_restore::RestoredStandaloneAgentContext {
                    name: "plan-name".to_string(),
                    color: Some("blue".to_string()),
                }
            )
        );
        // The name is asked for with a streaming request, which reads the
        // local API's plain JSON reply as a failed stream, and then without
        // streaming (the fallback `queryModelWithoutStreaming` takes).
        assert!(
            !naming.requests.is_empty()
                && naming
                    .requests
                    .iter()
                    .all(|request| request.starts_with("POST /v1/messages")),
            "{:?}",
            naming.requests
        );
    }

    /// CC `:183`: a session titled by the time the name comes is left as it
    /// is.
    #[test]
    fn naming_the_session_from_the_plan_leaves_a_session_titled_meanwhile() {
        let naming = name_from_plan(Some("Named"), r#"{"name":"plan-name"}"#);
        assert!(!naming.requests.is_empty(), "the name was asked for");
        assert_eq!(naming.title.as_deref(), Some("Named"));
        assert_eq!(naming.agent_name, None);
        assert!(
            !naming.transcript.contains("custom-title"),
            "{}",
            naming.transcript
        );
        assert_eq!(
            naming.border,
            Some(
                crate::utils::session_restore::RestoredStandaloneAgentContext {
                    name: "old".to_string(),
                    color: Some("blue".to_string()),
                }
            )
        );
    }

    /// CC `:183` `if (!name || …) return`: an empty name is no name.
    #[test]
    fn naming_the_session_from_the_plan_ignores_an_empty_name() {
        let naming = name_from_plan(None, r#"{"name":""}"#);
        assert!(!naming.requests.is_empty(), "the name was asked for");
        assert_eq!(naming.title, None);
        assert_eq!(naming.agent_name, None);
        assert!(
            !naming.transcript.contains("custom-title"),
            "{}",
            naming.transcript
        );
    }
}
