//! Maps to: CC `components/permissions/PermissionDecisionDebugInfo.tsx`.
//!
//! Supports the full `PermissionDecisionReason` union used by the permission
//! runtime, including compound subcommands, suggestions, and unreachable-rule
//! diagnostics.
//!
//! CC builds each reason line as a Chalk-styled string — `chalk.bold` names,
//! `color('success' | 'error', theme)` icons — and renders it through `<Ansi>`,
//! or as the child of an Ink `<Text>`, which writes embedded SGR verbatim.
//! This port builds the same strings and renders them through iocraft's `Ansi`,
//! the port of CC `ink/Ansi.tsx` (same transport as
//! `permission_rule_explanation.rs`).

use crate::components::design_system::color::{ColorType, color};
use crate::types::permissions::{PermissionMode, PermissionUpdate};
use crate::utils::permissions::permission_mode::permission_mode_title;
use crate::utils::permissions::permission_result::{
    PermissionDecision, PermissionDecisionReason, PermissionResult,
};
use crate::utils::permissions::permission_rule_parser::permission_rule_value_to_string;
use crate::utils::permissions::permission_update::extract_rules;
use crate::utils::permissions::permissions::permission_rule_source_display_string;
use crate::utils::permissions::shadowed_rule_detection::{
    DetectUnreachableRulesOptions, UnreachableRule, detect_unreachable_rules,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `extractDirectories(...)`.
fn extract_directories(updates: &[PermissionUpdate]) -> Vec<String> {
    updates
        .iter()
        .flat_map(|update| match update {
            PermissionUpdate::AddDirectories { directories, .. } => directories.clone(),
            _ => Vec::new(),
        })
        .collect()
}

/// Maps to: CC `extractMode(...)`.
fn extract_mode(updates: &[PermissionUpdate]) -> Option<PermissionMode> {
    updates.iter().rev().find_map(|update| match update {
        PermissionUpdate::SetMode { mode, .. } => Some(*mode),
        _ => None,
    })
}

/// Maps to: CC `:25-59#decisionReasonDisplayString` — the Chalk-styled string
/// CC hands to `<Ansi>`.
fn decision_reason_display_string(reason: &PermissionDecisionReason) -> String {
    // CC `:30-35`: the classifier arm exists under either classifier build
    // feature.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::BashClassifier,
    ) || crate::utils::permissions::permission_setup::is_transcript_classifier_feature_enabled()
    {
        if let PermissionDecisionReason::Classifier { classifier, reason } = reason {
            return format!("{} classifier: {reason}", chalk::bold(classifier));
        }
    }
    match reason {
        PermissionDecisionReason::Rule { rule } => format!(
            "{} rule from {}",
            chalk::bold(&permission_rule_value_to_string(&rule.rule_value)),
            permission_rule_source_display_string(rule.source),
        ),
        PermissionDecisionReason::Mode { mode } => {
            format!("{} mode", permission_mode_title(*mode))
        }
        PermissionDecisionReason::SandboxOverride { .. } => {
            "Requires permission to bypass sandbox".to_string()
        }
        PermissionDecisionReason::WorkingDir { reason }
        | PermissionDecisionReason::SafetyCheck { reason, .. }
        | PermissionDecisionReason::Other { reason }
        | PermissionDecisionReason::AsyncAgent { reason } => reason.clone(),
        PermissionDecisionReason::PermissionPromptTool {
            permission_prompt_tool_name,
            ..
        } => format!(
            "{} permission prompt tool",
            chalk::bold(permission_prompt_tool_name)
        ),
        // CC `decisionReason.reason ? … : …` — JS truthiness, so an empty
        // reason takes the bare branch.
        PermissionDecisionReason::Hook {
            hook_name, reason, ..
        } => match reason.as_deref().filter(|reason| !reason.is_empty()) {
            Some(reason) => format!("{} hook: {reason}", chalk::bold(hook_name)),
            None => format!("{} hook", chalk::bold(hook_name)),
        },
        // CC `default: return ''`, reached by `classifier` with both
        // classifier features off. `subcommandResults` is excluded by CC's
        // parameter type.
        PermissionDecisionReason::Classifier { .. }
        | PermissionDecisionReason::SubcommandResults { .. } => String::new(),
    }
}

fn result_parts(
    result: &PermissionResult,
) -> (
    &'static str,
    Option<&PermissionDecisionReason>,
    &[PermissionUpdate],
) {
    match result {
        PermissionResult::Allow {
            decision_reason, ..
        } => ("allow", decision_reason.as_ref(), &[]),
        PermissionResult::Ask {
            decision_reason,
            suggestions,
            ..
        }
        | PermissionResult::Passthrough {
            decision_reason,
            suggestions,
            ..
        } => (result.behavior(), decision_reason.as_ref(), suggestions),
        PermissionResult::Deny {
            decision_reason, ..
        } => ("deny", Some(decision_reason), &[]),
    }
}

/// CC `<Text dimColor>{'  '}⎿{'  '}</Text>` (`:86-88`, `:129-131`), the first
/// run of a Text whose rest is `<Ansi>`. iocraft has no carrier that mixes a
/// styled run and an `Ansi` parse in one flow, so the run is colorized the way
/// Ink colorizes a `<Text color>` (ThemedText's `dimColor` is the inactive
/// foreground) and the line goes through one `Ansi`; wrapped lines then start
/// at the Text's left edge, as in CC.
fn dim_branch_prefix(theme: &Theme) -> String {
    color(Some(theme.inactive), ColorType::Foreground)("  ⎿  ")
}

#[derive(Default, Props)]
struct SuggestedRulesProps {
    suggestions: Vec<PermissionUpdate>,
}

/// Maps to: CC `:120-140#SuggestedRules`.
#[component]
fn SuggestedRules(props: &SuggestedRulesProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let rules = extract_rules(&props.suggestions);
    if rules.is_empty() {
        return element! { View() {} }.into_any();
    }
    let content = format!(
        "{}Suggested rules: {}",
        dim_branch_prefix(&theme),
        rules
            .iter()
            .map(|rule| chalk::bold(&permission_rule_value_to_string(rule)))
            .collect::<Vec<_>>()
            .join(", "),
    );
    element! { Ansi(content: content, wrap: TextWrap::Wrap) }.into_any()
}

#[derive(Default, Props)]
struct PermissionDecisionInfoItemProps {
    decision_reason: Option<PermissionDecisionReason>,
}

/// Maps to: CC `:61-118#PermissionDecisionInfoItem`. Its `title` prop is not
/// carried: the one caller (`:323`) passes only `decisionReason`.
#[component]
fn PermissionDecisionInfoItem(
    props: &PermissionDecisionInfoItemProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let Some(decision_reason) = props.decision_reason.as_ref() else {
        return element! { View() {} }.into_any();
    };
    // CC `:67-110#formatDecisionReason`.
    let formatted = match decision_reason {
        PermissionDecisionReason::SubcommandResults { reasons } => {
            let figures = crate::constants::figures::get();
            let rows = reasons
                .iter()
                .map(|(subcommand, result)| {
                    let (behavior, child_reason, suggestions) = result_parts(result);
                    // CC `:74-77`.
                    let icon = if behavior == "allow" {
                        color(Some(theme.success), ColorType::Foreground)(figures.tick)
                    } else {
                        color(Some(theme.error), ColorType::Foreground)(figures.cross)
                    };
                    let child_line = child_reason
                        .filter(|reason| {
                            !matches!(reason, PermissionDecisionReason::SubcommandResults { .. })
                        })
                        .map(|reason| {
                            format!(
                                "{}{}",
                                dim_branch_prefix(&theme),
                                decision_reason_display_string(reason)
                            )
                        });
                    let suggestions = (behavior == "ask").then(|| suggestions.to_vec());
                    element! {
                        View(flex_direction: FlexDirection::Column) {
                            // CC `:80-82` `<Text>{icon} {subcommand}</Text>`.
                            Ansi(content: format!("{icon} {subcommand}"), wrap: TextWrap::Wrap)
                            // CC `:83-93`.
                            #(child_line.map(|line| element! {
                                Ansi(content: line, wrap: TextWrap::Wrap)
                            }))
                            // CC `:94-96`.
                            #(suggestions.map(|suggestions| element! {
                                SuggestedRules(suggestions: suggestions)
                            }))
                        }
                    }
                })
                .collect::<Vec<_>>();
            element! {
                View(flex_direction: FlexDirection::Column) {
                    #(rows)
                }
            }
            .into_any()
        }
        // CC `:103-108` `<Text><Ansi>{…}</Ansi></Text>`.
        _ => element! {
            Ansi(content: decision_reason_display_string(decision_reason), wrap: TextWrap::Wrap)
        }
        .into_any(),
    };
    element! {
        View(flex_direction: FlexDirection::Column) {
            #(Some(formatted))
        }
    }
    .into_any()
}

fn decision_parts(
    result: &PermissionDecision,
) -> (
    &'static str,
    Option<&str>,
    Option<&PermissionDecisionReason>,
    &[PermissionUpdate],
) {
    match result {
        PermissionDecision::Allow {
            decision_reason, ..
        } => ("allow", None, decision_reason.as_ref(), &[]),
        PermissionDecision::Ask {
            message,
            decision_reason,
            suggestions,
            ..
        } => ("ask", Some(message), decision_reason.as_ref(), suggestions),
        PermissionDecision::Deny {
            message,
            decision_reason,
            ..
        } => ("deny", Some(message), Some(decision_reason), &[]),
    }
}

/// CC `:267-296`, the `unreachableRules` memo.
fn matching_unreachable_rules(
    context: &crate::tool::ToolPermissionContext,
    suggestions: &[PermissionUpdate],
    tool_name: Option<&str>,
) -> Vec<UnreachableRule> {
    let sandbox_auto_allow_enabled =
        crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled()
            && crate::utils::sandbox::sandbox_adapter::is_auto_allow_bash_if_sandboxed_enabled(
                &crate::utils::settings::get_initial_settings(),
            );
    let all = detect_unreachable_rules(
        context,
        DetectUnreachableRulesOptions {
            sandbox_auto_allow_enabled,
        },
    );
    let suggested = extract_rules(suggestions);
    if !suggested.is_empty() {
        return all
            .into_iter()
            .filter(|unreachable| {
                suggested.iter().any(|rule| {
                    rule.tool_name == unreachable.rule.rule_value.tool_name
                        && rule.rule_content == unreachable.rule.rule_value.rule_content
                })
            })
            .collect();
    }
    // CC `:291` `if (toolName)`: an empty name filters nothing.
    match tool_name.filter(|tool_name| !tool_name.is_empty()) {
        Some(tool_name) => all
            .into_iter()
            .filter(|unreachable| unreachable.rule.rule_value.tool_name == tool_name)
            .collect(),
        None => all,
    }
}

#[derive(Default, Props)]
pub struct PermissionDecisionDebugInfoProps {
    /// CC `permissionResult`. Optional only because iocraft props need a
    /// default; every caller passes the request's decision.
    pub permission_result: Option<PermissionDecision>,
    /// CC `toolName`: filters unreachable rules to this tool.
    pub tool_name: Option<String>,
}

/// Maps to: CC `PermissionDecisionDebugInfo(...)` render path.
#[component]
pub fn PermissionDecisionDebugInfo(
    props: &PermissionDecisionDebugInfoProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:262`.
    let tool_permission_context = crate::state::app_state::use_app_state(&mut hooks, |state| {
        std::sync::Arc::clone(&state.tool_permission_context)
    });
    let theme = hooks.use_context::<Theme>();
    let Some(permission_result) = props.permission_result.as_ref() else {
        return element! { View() {} }.into_any();
    };
    let (behavior, message, reason, suggestions) = decision_parts(permission_result);
    let behavior = behavior.to_string();
    let message = message.map(str::to_string);
    let reason = reason.cloned();
    let rules = extract_rules(suggestions)
        .iter()
        .map(permission_rule_value_to_string)
        .collect::<Vec<_>>();
    let directories = extract_directories(suggestions);
    let mode = extract_mode(suggestions).map(permission_mode_title);
    let no_displayable_suggestions = rules.is_empty() && directories.is_empty() && mode.is_none();
    let suggestion_label = if suggestions.is_empty() {
        "Suggestions "
    } else {
        "Suggestion "
    };
    let unreachable = matching_unreachable_rules(
        &tool_permission_context,
        suggestions,
        props.tool_name.as_deref(),
    );
    let width = 10u32;
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row) {
                View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                    Text(content: "Behavior ".to_string(), color: theme.inactive)
                }
                Text(content: behavior)
            }
            #(message.map(|message| element! {
                View(flex_direction: FlexDirection::Row) {
                    View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                        Text(content: "Message ".to_string(), color: theme.inactive)
                    }
                    Text(content: message, wrap: TextWrap::Wrap)
                }
            }))
            View(flex_direction: FlexDirection::Row) {
                View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                    Text(content: "Reason ".to_string(), color: theme.inactive)
                }
                // CC `:320-324`.
                #(Some(match reason {
                    None => element! { Text(content: "undefined".to_string()) }.into_any(),
                    Some(reason) => element! {
                        PermissionDecisionInfoItem(decision_reason: Some(reason))
                    }
                    .into_any(),
                }))
            }
            #(if no_displayable_suggestions {
                Some(element! {
                    View(flex_direction: FlexDirection::Row) {
                        View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                            Text(content: suggestion_label.to_string(), color: theme.inactive)
                        }
                        Text(content: "None".to_string())
                    }
                })
            } else {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        View(flex_direction: FlexDirection::Row) {
                            View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                                Text(content: "Suggestions ".to_string(), color: theme.inactive)
                            }
                            Text(content: " ".to_string())
                        }
                        #((!rules.is_empty()).then(|| element! {
                            View(flex_direction: FlexDirection::Row) {
                                View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                                    Text(content: " Rules ".to_string(), color: theme.inactive)
                                }
                                View(flex_direction: FlexDirection::Column) {
                                    // CC `:222` `{figures.bullet} {rule}`: `●`.
                                    #(rules.into_iter().map(|rule| element! { Text(content: format!("{} {rule}", crate::constants::figures::get().bullet), wrap: TextWrap::Wrap) }))
                                }
                            }
                        }))
                        #((!directories.is_empty()).then(|| element! {
                            View(flex_direction: FlexDirection::Row) {
                                View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                                    Text(content: " Directories ".to_string(), color: theme.inactive)
                                }
                                View(flex_direction: FlexDirection::Column) {
                                    // CC `:238` `{figures.bullet} {dir}`.
                                    #(directories.into_iter().map(|directory| element! { Text(content: format!("{} {directory}", crate::constants::figures::get().bullet), wrap: TextWrap::Wrap) }))
                                }
                            }
                        }))
                        #(mode.map(|mode| element! {
                            View(flex_direction: FlexDirection::Row) {
                                View(justify_content: JustifyContent::FLEX_END, min_width: width) {
                                    Text(content: " Mode ".to_string(), color: theme.inactive)
                                }
                                Text(content: mode.to_string())
                            }
                        }))
                    }
                })
            })
            #((!unreachable.is_empty()).then(|| element! {
                View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    // CC `:328-330` `{figures.warning} Unreachable Rules`.
                    Text(content: format!("{} Unreachable Rules ({})", crate::constants::figures::get().warning, unreachable.len()), color: theme.warning)
                    #(unreachable.into_iter().map(|item| element! {
                        View(flex_direction: FlexDirection::Column, margin_left: 2u32) {
                            Text(content: permission_rule_value_to_string(&item.rule.rule_value), color: theme.warning)
                            Text(content: format!("  {}", item.reason), color: theme.inactive, wrap: TextWrap::Wrap)
                            Text(content: format!("  Fix: {}", item.fix), color: theme.inactive, wrap: TextWrap::Wrap)
                        }
                    }))
                }
            }))
        }
    }
    .into_any()
}
