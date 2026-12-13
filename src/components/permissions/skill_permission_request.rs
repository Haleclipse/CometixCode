//! Maps to: CC
//! `components/permissions/SkillPermissionRequest/SkillPermissionRequest.tsx`.
//!
//! Permission dialog for Skill tool invocations. It mirrors the official
//! option model (`yes`, `yes-exact`, `yes-prefix`, `no`) through the shared
//! `PermissionPrompt`, which owns the keys (and so the `select` overlay),
//! Tab-to-amend and Esc, and returns permission-rule updates through the
//! Rust prompt response seam.

use super::permission_dialog::PermissionDialog;
use super::permission_prompt::{FeedbackType, PermissionPrompt, PermissionPromptOption};
use super::permission_rule_explanation::{PermissionRuleExplanation, PermissionRuleToolType};
use super::worker_badge::WorkerBadgeProps;
use crate::tools::skill_tool::constants::SKILL_TOOL_NAME;
use crate::types::permissions::{
    PermissionBehavior, PermissionMode, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionRuleValue, PermissionUpdate,
    PermissionUpdateDestination,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `SkillOptionValue` (:21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillPermissionOptionValue {
    Yes,
    YesExact,
    YesPrefix,
    No,
}

impl SkillPermissionOptionValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::YesExact => "yes-exact",
            Self::YesPrefix => "yes-prefix",
            Self::No => "no",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        [Self::Yes, Self::YesExact, Self::YesPrefix, Self::No]
            .into_iter()
            .find(|option| option.as_str() == value)
    }
}

#[derive(Default, Props)]
pub struct SkillPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// CC `handleSelect`'s decisions; Esc is a `Deny` here too.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: SKILL_TOOL_NAME.to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: PermissionRuleValue::new(SKILL_TOOL_NAME, None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: PermissionMode::Default,
    }
}

/// Maps to: CC `parseInput(...)` inside `SkillPermissionRequest`.
pub fn skill_name_from_permission_input(input: &serde_json::Value) -> String {
    input
        .get("skill")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string()
}

fn original_cwd_for_label() -> String {
    crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string()
}

fn skill_prefix(skill: &str) -> &str {
    match skill.find(' ') {
        Some(space_index) if space_index > 0 => &skill[..space_index],
        _ => skill,
    }
}

/// Maps to: CC `options` (SkillPermissionRequest.tsx:64-113): yes/no
/// amendable, the always-allow labels' skill, prefix and directory bold.
fn skill_prompt_options(
    skill: &str,
    original_cwd: &str,
    show_always_allow_options: bool,
) -> Vec<PermissionPromptOption> {
    let bold = |text: &str| {
        let mut segment = StyledSegment::new(text);
        segment.styles.bold = Some(true);
        segment
    };
    let mut options = vec![
        PermissionPromptOption::new(SkillPermissionOptionValue::Yes.as_str(), "Yes")
            .with_feedback(FeedbackType::Accept),
    ];

    if show_always_allow_options {
        options.push(
            PermissionPromptOption::new(
                SkillPermissionOptionValue::YesExact.as_str(),
                format!("Yes, and don't ask again for {skill} in {original_cwd}"),
            )
            .with_label_segments(vec![
                StyledSegment::new("Yes, and don't ask again for "),
                bold(skill),
                StyledSegment::new(" in "),
                bold(original_cwd),
            ]),
        );

        if let Some(space_index) = skill.find(' ').filter(|space_index| *space_index > 0) {
            let command_prefix = format!("{}:*", &skill[..space_index]);
            options.push(
                PermissionPromptOption::new(
                    SkillPermissionOptionValue::YesPrefix.as_str(),
                    format!(
                        "Yes, and don't ask again for {command_prefix} commands in {original_cwd}"
                    ),
                )
                .with_label_segments(vec![
                    StyledSegment::new("Yes, and don't ask again for "),
                    bold(&command_prefix),
                    StyledSegment::new(" commands in "),
                    bold(original_cwd),
                ]),
            );
        }
    }

    options.push(
        PermissionPromptOption::new(SkillPermissionOptionValue::No.as_str(), "No")
            .with_feedback(FeedbackType::Reject),
    );
    options
}

/// Maps to: CC `handleSelect(...)` update payloads in
/// `SkillPermissionRequest`.
pub fn skill_permission_option_to_prompt_response(
    value: SkillPermissionOptionValue,
    skill: &str,
) -> PermissionPromptResponse {
    match value {
        SkillPermissionOptionValue::Yes => {
            PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
        }
        SkillPermissionOptionValue::YesExact => {
            PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
                .with_permission_updates(vec![PermissionUpdate::AddRules {
                    destination: PermissionUpdateDestination::LocalSettings,
                    behavior: PermissionBehavior::Allow,
                    rules: vec![PermissionRuleValue::new(
                        SKILL_TOOL_NAME,
                        Some(skill.to_string()),
                    )],
                }])
        }
        SkillPermissionOptionValue::YesPrefix => {
            PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
                .with_permission_updates(vec![PermissionUpdate::AddRules {
                    destination: PermissionUpdateDestination::LocalSettings,
                    behavior: PermissionBehavior::Allow,
                    rules: vec![PermissionRuleValue::new(
                        SKILL_TOOL_NAME,
                        Some(format!("{}:*", skill_prefix(skill))),
                    )],
                }])
        }
        SkillPermissionOptionValue::No => {
            PermissionPromptResponse::new(PermissionPromptChoice::Deny)
        }
    }
}

/// Maps to: CC `SkillPermissionRequest` render path.
#[component]
pub fn SkillPermissionRequest(
    props: &SkillPermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = props.request.clone().unwrap_or_else(default_request);
    // CC `SkillPermissionRequest.tsx:62`.
    super::hooks::use_permission_request_logging(&mut hooks, &request.tool_use_id);
    let skill = skill_name_from_permission_input(&request.input);
    let original_cwd = original_cwd_for_label();
    // CC :65 `shouldShowAlwaysAllowOptions()`.
    let options = skill_prompt_options(
        &skill,
        &original_cwd,
        crate::utils::permissions::permissions_loader::should_show_always_allow_options(),
    );
    // CC :123-215 `handleSelect`: "yes" and "no" carry the amend feedback.
    let handle_select = {
        let on_select = props.on_select.clone();
        let on_reject = props.on_reject.clone();
        let skill = skill.clone();
        Handler::from(move |(value, feedback): (String, Option<String>)| {
            let Some(value) = SkillPermissionOptionValue::from_value(&value) else {
                return;
            };
            let response = skill_permission_option_to_prompt_response(value, &skill);
            let response = match (value, feedback) {
                (
                    SkillPermissionOptionValue::Yes | SkillPermissionOptionValue::No,
                    Some(feedback),
                ) => response.with_feedback(feedback),
                _ => response,
            };
            // CC :208-209: `toolUseConfirm.onReject(feedback)`, then
            // `onReject()`. The answer here wakes the turn's thread at once,
            // where CC's promise lets the turn go on only after both calls,
            // so `on_reject` goes first: the queue is popped before the turn
            // can read it.
            if value == SkillPermissionOptionValue::No {
                on_reject(());
            }
            on_select(response);
        })
    };
    // CC :217-230 `handleCancel`: the rejection without feedback.
    let handle_cancel = {
        let on_select = props.on_select.clone();
        let on_reject = props.on_reject.clone();
        Handler::from(move |()| {
            on_reject(());
            on_select(PermissionPromptResponse::new(PermissionPromptChoice::Deny));
        })
    };
    // Maps to: CC `SkillPermissionRequest.tsx:46-52`
    // ```
    // const commandObj =
    //   toolUseConfirm.permissionResult.behavior === 'ask' &&
    //   toolUseConfirm.permissionResult.metadata &&
    //   'command' in toolUseConfirm.permissionResult.metadata
    //     ? toolUseConfirm.permissionResult.metadata.command
    //     : undefined
    // ```
    // and `:236` `<Text dimColor>{commandObj?.description}</Text>`.
    //
    // This is the SKILL's own description, produced by `SkillTool.ts:576`. It is
    // NOT `toolUseConfirm.description` (`SkillTool.ts:342` →
    // `Execute skill: ${skill}`, the tool describing itself) and not the
    // decision's `message`; the port rendered `description` until #133 gave the
    // request its `metadata` carrier.
    //
    // The `behavior === 'ask'` guard is structural in this port: `metadata` only
    // ever reaches `PermissionRequest` from `PermissionResult::Ask`
    // (`permissions.rs#process_tool_permission_result`).
    let command_description = match request.metadata.as_ref() {
        Some(crate::utils::permissions::permission_result::PermissionMetadata::Command {
            command,
        }) => command.description.clone().unwrap_or_default(),
        None => String::new(),
    };

    element! {
        PermissionDialog(
            title: format!("Use skill \"{skill}\"?"),
            worker_badge: props.worker_badge.clone(),
        ) {
            Text(
                content: "Claude may use instructions, code, or files from this Skill.".to_string(),
                wrap: TextWrap::Wrap,
            )
            // CC `:235-237` renders this Box unconditionally; `commandObj?.description`
            // simply resolves to `undefined` and the dim Text is empty, so the
            // `paddingY={1}` block still occupies its rows.
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                // CC :236 `<Text dimColor>`.
                Text(content: command_description.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
            }
            View(flex_direction: FlexDirection::Column) {
                PermissionRuleExplanation(
                    decision_reason: request.decision_reason.clone(),
                    tool_type: PermissionRuleToolType::Tool,
                    permission_mode: request.mode,
                )
                // CC :244-249.
                PermissionPrompt(
                    options,
                    on_select: handle_select,
                    on_cancel: handle_cancel,
                )
            }
        }
    }
}
