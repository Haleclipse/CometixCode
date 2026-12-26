//! Maps to: CC `screens/Doctor.tsx`.
//!
//! The diagnostic is that of a development build (`utils/doctor_diagnostic.rs`).
//! The dist-tag fetch, the published versions of CC's own package, is not
//! ported: nothing publishes builds of this port, and its row always reads as
//! CC's failure. The screen cleans no version locks.

use crate::components::design_system::pane::Pane;
use crate::components::keybinding_warnings::{KeybindingWarningItem, KeybindingWarnings};
use crate::components::mcp::mcp_parsing_warnings::McpParsingWarnings;
use crate::components::press_enter_to_continue::PressEnterToContinue;
use crate::components::sandbox::sandbox_doctor_section::SandboxDoctorSection;
use crate::components::validation_errors_list::ValidationErrorsList;
use crate::constants::figures;
use crate::state::app_state::use_app_state;
use crate::types::plugin::get_plugin_error_message;
use crate::utils::doctor_context_warnings::{DoctorContextWarningsInput, check_context_warnings};
use crate::utils::doctor_diagnostic::{DiagnosticInfo, RipgrepMode, get_doctor_diagnostic};
use crate::utils::env_validation::{
    EnvVarValidationResult, EnvVarValidationStatus, validate_bounded_int_env_var,
};
use crate::utils::native_installer::pid_lock::{
    LockInfo, cleanup_stale_locks, get_all_lock_info, is_pid_based_locking_enabled,
};
use crate::utils::shell::output_limits::{BASH_MAX_OUTPUT_DEFAULT, BASH_MAX_OUTPUT_UPPER_LIMIT};
use crate::utils::task::output_formatting::{TASK_MAX_OUTPUT_DEFAULT, TASK_MAX_OUTPUT_UPPER_LIMIT};
use iocraft::prelude::*;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
struct EnvValidationWarning {
    name: &'static str,
    result: EnvVarValidationResult,
}

/// Maps to: CC `screens/Doctor.tsx` `envValidationErrors` memo and
/// `utils/envValidation.ts` `validateBoundedIntEnvVar` call site.
fn doctor_validate_env_value(
    name: &'static str,
    value: Option<&str>,
    default: usize,
    upper_limit: usize,
) -> Option<EnvValidationWarning> {
    let result = validate_bounded_int_env_var(name, value, default, upper_limit);
    (result.status != EnvVarValidationStatus::Valid)
        .then_some(EnvValidationWarning { name, result })
}

/// Maps to: CC `screens/Doctor.tsx` `envValidationErrors` `envVars.map(...)`.
fn doctor_validate_env_var(
    name: &'static str,
    default: usize,
    upper_limit: usize,
) -> Option<EnvValidationWarning> {
    let value = crate::utils::process_env::var(name);
    doctor_validate_env_value(name, value.as_deref(), default, upper_limit)
}

/// Maps to: CC `screens/Doctor.tsx` `envValidationErrors`.
fn env_validation_warnings() -> Vec<EnvValidationWarning> {
    let max_output_tokens = crate::utils::context::get_model_max_output_tokens("claude-opus-4-6");
    [
        (
            "BASH_MAX_OUTPUT_LENGTH",
            BASH_MAX_OUTPUT_DEFAULT,
            BASH_MAX_OUTPUT_UPPER_LIMIT,
        ),
        (
            "TASK_MAX_OUTPUT_LENGTH",
            TASK_MAX_OUTPUT_DEFAULT,
            TASK_MAX_OUTPUT_UPPER_LIMIT,
        ),
        (
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            max_output_tokens.default as usize,
            max_output_tokens.upper_limit as usize,
        ),
    ]
    .into_iter()
    .filter_map(|(name, default, upper)| doctor_validate_env_var(name, default, upper))
    .collect()
}

/// CC `Doctor.tsx:132-133`: `getInitialSettings()?.autoUpdatesChannel ??
/// 'latest'`.
fn doctor_auto_update_channel() -> String {
    crate::utils::settings::get_initial_settings()
        .auto_updates_channel
        .unwrap_or_else(|| "latest".to_string())
}

/// Maps to CC `screens/Doctor.tsx` `VersionLockInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionLockInfo {
    pub enabled: bool,
    pub locks: Vec<LockInfo>,
    pub locks_dir: String,
    pub stale_locks_cleaned: usize,
}

/// Maps to CC `Doctor.tsx` PID-lock effect branch.
///
/// Safety divergence: CC calls `cleanupStaleLocks(locksDir)` before reading
/// locks. Cometix's `cleanup_stale_locks` is safe-disabled and removes
/// nothing, so this remains a read-only Doctor diagnostic.
fn get_doctor_version_lock_info_readonly() -> VersionLockInfo {
    if !is_pid_based_locking_enabled() {
        return VersionLockInfo {
            enabled: false,
            locks: Vec::new(),
            locks_dir: String::new(),
            stale_locks_cleaned: 0,
        };
    }

    let locks_dir = crate::utils::xdg::get_xdg_state_home()
        .join("claude")
        .join("locks");
    let stale_locks_cleaned = cleanup_stale_locks(&locks_dir);
    let locks = get_all_lock_info(&locks_dir);
    VersionLockInfo {
        enabled: true,
        locks,
        locks_dir: locks_dir.display().to_string(),
        stale_locks_cleaned,
    }
}

fn doctor_search_status(diagnostic: &DiagnosticInfo) -> String {
    let status = if diagnostic.ripgrep_status.working {
        "OK"
    } else {
        "Not working"
    };
    let mode = match diagnostic.ripgrep_status.mode {
        RipgrepMode::Embedded => "bundled".to_string(),
        RipgrepMode::Builtin => "vendor".to_string(),
        RipgrepMode::System => diagnostic
            .ripgrep_status
            .system_path
            .clone()
            .unwrap_or_else(|| "system".to_string()),
    };
    format!("{status} ({mode})")
}
/// Maps to: CC `screens/Doctor.tsx` `Props`.
#[derive(Default, Props)]
pub struct DoctorProps<'a> {
    /// CC `onDone: LocalJSXCommandOnDone`.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
    /// Maps to CC `screens/Doctor.tsx` `<KeybindingWarnings />`, with the
    /// runtime keybinding loader snapshot supplied by the caller.
    pub keybinding_customization_enabled: bool,
    pub keybindings_path: String,
    pub keybinding_warnings: Vec<KeybindingWarningItem>,
}

/// Maps to: CC `screens/Doctor.tsx` `Doctor`.
#[component]
pub fn Doctor<'a>(props: &mut DoctorProps<'a>, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let mut should_close = hooks.use_state(|| false);
    // CC `Doctor.tsx:108`.
    crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings(
        &mut hooks, None, true,
    );

    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let handlers: crate::keybindings::use_keybinding::KeybindingHandlers = vec![
        (
            "confirm:yes".to_string(),
            Box::new(move || {
                should_close.set(true);
                true
            }),
        ),
        (
            "confirm:no".to_string(),
            Box::new(move || {
                should_close.set(true);
                true
            }),
        ),
    ];
    crate::keybindings::use_keybinding::use_keybindings(
        &mut hooks,
        runtime,
        handlers,
        crate::keybindings::types::ContextName::Confirmation,
        || true,
    );

    // CC `:231-233` `handleDismiss`.
    if should_close.get() {
        should_close.set(false);
        (props.on_done)(crate::types::command::LocalCommandUiDone {
            result: Some("Claude Code diagnostics dismissed".to_string()),
            display: Some(crate::types::command::CommandResultDisplay::System),
            ..Default::default()
        });
    }

    // CC `Doctor.tsx:171-172` `void getDoctorDiagnostic().then(setDiagnostic)`:
    // fetched off the render thread (it runs `npm`), the loading row standing
    // until it is in (`:244-251`). `@cometix offset:` fetched once per
    // mount; CC's effect fetches again when the tools, the agent definitions
    // or the permission context change (`:229`), none of which the
    // diagnostic reads.
    let mut diagnostic = hooks.use_state(|| None::<DiagnosticInfo>);
    let diagnostic_receiver = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("doctor-diagnostic".to_string())
            .spawn(move || {
                let _ = sender.send_blocking(get_doctor_diagnostic());
            });
        Arc::new(receiver)
    });
    hooks.use_future(async move {
        if let Ok(built) = diagnostic_receiver.recv().await {
            diagnostic.set(Some(built));
        }
    });
    // CC `Doctor.tsx:157-168` `useMemo(..., [])`: validated once per mount, so
    // its debug logging does not repeat on every frame.
    let env_warnings = hooks.use_memo(env_validation_warnings, ());
    let auto_update_channel = doctor_auto_update_channel();
    let keybinding_warnings = props.keybinding_warnings.clone();
    let keybindings_path = props.keybindings_path.clone();
    let keybinding_customization_enabled = props.keybinding_customization_enabled;
    // What the screen reads for itself (`Doctor.tsx:104-137`, `:171-229`).
    let agent_definitions = use_app_state(&mut hooks, |state| Arc::clone(&state.agent_definitions));
    let mcp = use_app_state(&mut hooks, |state| Arc::clone(&state.mcp));
    let tool_permission_context = use_app_state(&mut hooks, |state| {
        Arc::clone(&state.tool_permission_context)
    });
    let plugins = use_app_state(&mut hooks, |state| Arc::clone(&state.plugins));
    let plugin_errors = plugins.errors.clone();
    // `useSettingsErrors()` without the MCP errors, which are all that
    // `getSettingsWithAllErrors` adds.
    let settings_errors =
        hooks.use_state(|| crate::utils::settings::get_settings_with_errors().errors);
    crate::hooks::use_settings_change::use_settings_change(&mut hooks, move |_, _| {
        let mut settings_errors = settings_errors;
        settings_errors.set(crate::utils::settings::get_settings_with_errors().errors);
    });
    let settings_errors = settings_errors.read().clone();
    let version_lock_info = hooks.use_const(get_doctor_version_lock_info_readonly);
    let agent_parse_errors = agent_definitions.failed_files.clone();
    let context_warnings = hooks.use_memo(
        || {
            check_context_warnings(&DoctorContextWarningsInput {
                memory_files: crate::utils::claudemd::discover_claude_md_files(),
                agent_definitions: Some((*agent_definitions).clone()),
                tools: mcp.tools.clone(),
                tool_permission_context: (*tool_permission_context).clone(),
                sandbox_auto_allow_enabled:
                    crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled()
                        && crate::utils::sandbox::sandbox_adapter::is_auto_allow_bash_if_sandboxed_enabled(
                            &crate::utils::settings::get_initial_settings(),
                        ),
            })
        },
        (
            Arc::as_ptr(&agent_definitions) as usize,
            Arc::as_ptr(&mcp) as usize,
            Arc::as_ptr(&tool_permission_context) as usize,
        ),
    );
    let unreachable_rules_warning = context_warnings.unreachable_rules_warning.clone();
    let claude_md_warning = context_warnings.claude_md_warning.clone();
    let agent_warning = context_warnings.agent_warning.clone();
    let mcp_warning = context_warnings.mcp_warning.clone();
    let has_context_usage_warnings =
        claude_md_warning.is_some() || agent_warning.is_some() || mcp_warning.is_some();
    let warning_symbol = figures::get().warning.to_string();

    // Loading state
    let diagnostic = diagnostic.read().clone();
    let Some(diagnostic) = diagnostic else {
        return element! {
            Pane {
                Text(content: "Checking installation status…".to_string(), color: theme.inactive)
            }
        }
        .into_any();
    };
    let search_status = doctor_search_status(&diagnostic);

    element! {
        Pane {
            View(flex_direction: FlexDirection::Column) {
                Text(content: "Diagnostics".to_string(), weight: Weight::Bold)
                Text(content: format!("└ Currently running: {} ({})", diagnostic.installation_type.as_str(), diagnostic.version))
                #(diagnostic.package_manager.as_ref().map(|package_manager| element! {
                    Text(content: format!("└ Package manager: {package_manager}"))
                }))
                Text(content: format!("└ Path: {}", diagnostic.installation_path))
                Text(content: format!("└ Invoked: {}", diagnostic.invoked_binary))
                Text(content: format!("└ Config install method: {}", diagnostic.config_install_method))
                Text(content: format!("└ Search: {search_status}"))
                // CC `:281`, `:292`, `:305` put a `<Text></Text>` before these
                // three blocks; an Ink Text without children renders null
                // (`ink/components/Text.tsx:123-125`), so no row comes of it.
                #(diagnostic.recommendation.as_ref().map(|recommendation| element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: format!("Recommendation: {}", recommendation.lines().next().unwrap_or(recommendation)), color: theme.warning)
                        #(recommendation.lines().nth(1).map(|line| element! {
                            Text(content: line.to_string(), color: theme.inactive)
                        }))
                    }
                }))
                #(if diagnostic.multiple_installations.len() > 1 {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            Text(content: "Warning: Multiple installations found".to_string(), color: theme.warning)
                            #(diagnostic.multiple_installations.iter().map(|installation| element! {
                                Text(content: format!("└ {} at {}", installation.install_type, installation.path))
                            }))
                        }
                    })
                } else {
                    None
                })
                #(if diagnostic.warnings.is_empty() {
                    None
                } else {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            #(diagnostic.warnings.iter().map(|warning| element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Text(content: format!("Warning: {}", warning.issue), color: theme.warning)
                                    Text(content: format!("Fix: {}", warning.fix))
                                }
                            }))
                        }
                    })
                })
            }

            #(if settings_errors.is_empty() {
                None
            } else {
                Some(element! {
                    View(margin_top: 1u32, margin_bottom: 1u32, flex_direction: FlexDirection::Column) {
                        Text(content: "Invalid Settings".to_string(), weight: Weight::Bold)
                        ValidationErrorsList(errors: settings_errors)
                    }
                })
            })

            // CC `:324-342` and the sections after it are plain column
            // Boxes: no row between sections (only Invalid Settings'
            // `marginY`; the Diagnostics block's `<Text></Text>` render null).
            View(flex_direction: FlexDirection::Column) {
                Text(content: "Updates".to_string(), weight: Weight::Bold)
                Text(content: format!("└ Auto-updates: {}", if diagnostic.package_manager.is_some() { "Managed by package manager" } else { diagnostic.auto_updates.as_str() }))
                #(diagnostic.has_update_permissions.map(|has_permissions| element! {
                    Text(content: format!("└ Update permissions: {}", if has_permissions { "Yes" } else { "No (requires sudo)" }))
                }))
                Text(content: format!("└ Auto-update channel: {auto_update_channel}"))
                Text(content: "└ Failed to fetch versions".to_string(), color: theme.inactive)
            }

            SandboxDoctorSection()

            McpParsingWarnings()

            KeybindingWarnings(
                enabled: keybinding_customization_enabled,
                keybindings_path: keybindings_path,
                warnings: keybinding_warnings,
            )

            #(if env_warnings.is_empty() {
                None
            } else {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Environment Variables".to_string(), weight: Weight::Bold)
                        #(env_warnings.into_iter().map(|warning| {
                            let color = if warning.result.status == EnvVarValidationStatus::Capped { Some(theme.warning) } else { Some(theme.error) };
                            let message = warning.result.message.unwrap_or_default();
                            // CC `:356-363`: one `<Text>` (default wrap) holding a
                            // nested `<Text color>`, so the name and the message
                            // wrap as one flow (PORTING.md `Explicit structured
                            // Ink text-flow carrier`).
                            let mut message_segment = StyledSegment::new(message);
                            message_segment.styles.color = color;
                            let segments = vec![
                                StyledSegment::new(format!("└ {}: ", warning.name)),
                                message_segment,
                            ];
                            element! {
                                Text(segments: Some(segments))
                            }
                        }))
                    }
                }.into_any())
            })

            #(if version_lock_info.enabled {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Version Locks".to_string(), weight: Weight::Bold)
                        #(if version_lock_info.stale_locks_cleaned > 0 {
                            Some(element! {
                                Text(content: format!("└ Cleaned {} stale lock(s)", version_lock_info.stale_locks_cleaned), color: theme.inactive)
                            })
                        } else {
                            None
                        })
                        #(if version_lock_info.locks.is_empty() {
                            Some(element! {
                                Text(content: "└ No active version locks".to_string(), color: theme.inactive)
                            }.into_any())
                        } else {
                            Some(element! {
                                View(flex_direction: FlexDirection::Column) {
                                    #(version_lock_info.locks.into_iter().map(|lock| {
                                        let status = if lock.is_process_running { "(running)" } else { "(stale)" };
                                        let status_color = if lock.is_process_running { None } else { Some(theme.warning) };
                                        // CC `:381-388`: one `<Text>` flow; the
                                        // nested `(running)` has no color of its
                                        // own, `(stale)` is `color="warning"`.
                                        let mut status_segment = StyledSegment::new(status);
                                        status_segment.styles.color = status_color;
                                        let segments = vec![
                                            StyledSegment::new(format!("└ {}: PID {} ", lock.version, lock.pid)),
                                            status_segment,
                                        ];
                                        element! {
                                            Text(segments: Some(segments))
                                        }
                                    }))
                                }
                            }.into_any())
                        })
                    }
                })
            } else {
                None
            })

            #(if agent_parse_errors.is_empty() {
                None
            } else {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Agent Parse Errors".to_string(), weight: Weight::Bold, color: theme.error)
                        Text(content: format!("└ Failed to parse {} agent file(s):", agent_parse_errors.len()), color: theme.error)
                        #(agent_parse_errors.into_iter().map(|file| element! {
                            Text(content: format!("  └ {}: {}", file.path.display(), file.error), color: theme.inactive, wrap: TextWrap::Wrap)
                        }))
                    }
                })
            })

            #(if plugin_errors.is_empty() {
                None
            } else {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Plugin Errors".to_string(), weight: Weight::Bold, color: theme.error)
                        Text(content: format!("└ {} plugin error(s) detected:", plugin_errors.len()), color: theme.error)
                        #(plugin_errors.into_iter().map(|error| {
                            let source = if error.source().trim().is_empty() { "unknown".to_string() } else { error.source().to_owned() };
                            let plugin = error.plugin().filter(|plugin| !plugin.is_empty()).map(|plugin| format!(" [{plugin}]")).unwrap_or_default();
                            let message = get_plugin_error_message(&error);
                            element! {
                                Text(content: format!("  └ {source}{plugin}: {message}"), color: theme.inactive, wrap: TextWrap::Wrap)
                            }
                        }))
                    }
                })
            })

            #(unreachable_rules_warning.map(|warning| {
                let symbol = warning_symbol.clone();
                // CC `:435-441`: `<Text>└{' '}<Text color="warning">…</Text></Text>`,
                // one flow (likewise the three context-usage rows, `:460-499`).
                let mut message_segment = StyledSegment::new(format!("{symbol} {}", warning.message));
                message_segment.styles.color = Some(theme.warning);
                let segments = vec![StyledSegment::new("└ "), message_segment];
                element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Unreachable Permission Rules".to_string(), weight: Weight::Bold, color: theme.warning)
                        Text(segments: Some(segments))
                        #(warning.details.into_iter().map(|detail| element! {
                            Text(content: format!("  └ {detail}"), color: theme.inactive, wrap: TextWrap::Wrap)
                        }))
                    }
                }
            }))

            #(if has_context_usage_warnings {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Context Usage Warnings".to_string(), weight: Weight::Bold)
                        #(claude_md_warning.clone().map(|warning| {
                            let symbol = warning_symbol.clone();
                            let mut message_segment = StyledSegment::new(format!("{symbol} {}", warning.message));
                            message_segment.styles.color = Some(theme.warning);
                            let segments = vec![StyledSegment::new("└ "), message_segment];
                            element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Text(segments: Some(segments))
                                    Text(content: "  └ Files:".to_string())
                                    #(warning.details.into_iter().map(|detail| element! {
                                        Text(content: format!("    └ {detail}"), color: theme.inactive, wrap: TextWrap::Wrap)
                                    }))
                                }
                            }
                        }))
                        #(agent_warning.clone().map(|warning| {
                            let symbol = warning_symbol.clone();
                            let mut message_segment = StyledSegment::new(format!("{symbol} {}", warning.message));
                            message_segment.styles.color = Some(theme.warning);
                            let segments = vec![StyledSegment::new("└ "), message_segment];
                            element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Text(segments: Some(segments))
                                    Text(content: "  └ Top contributors:".to_string())
                                    #(warning.details.into_iter().map(|detail| element! {
                                        Text(content: format!("    └ {detail}"), color: theme.inactive, wrap: TextWrap::Wrap)
                                    }))
                                }
                            }
                        }))
                        #(mcp_warning.clone().map(|warning| {
                            let symbol = warning_symbol.clone();
                            let mut message_segment = StyledSegment::new(format!("{symbol} {}", warning.message));
                            message_segment.styles.color = Some(theme.warning);
                            let segments = vec![StyledSegment::new("└ "), message_segment];
                            element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Text(segments: Some(segments))
                                    Text(content: "  └ MCP servers:".to_string())
                                    #(warning.details.into_iter().map(|detail| element! {
                                        Text(content: format!("    └ {detail}"), color: theme.inactive, wrap: TextWrap::Wrap)
                                    }))
                                }
                            }
                        }))
                    }
                })
            } else {
                None
            })

            View(flex_direction: FlexDirection::Row) {
                PressEnterToContinue()
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_env_validation_warnings_match_official_bounded_integer_shape() {
        let invalid = doctor_validate_env_value(
            "BASH_MAX_OUTPUT_LENGTH",
            Some("not-a-number"),
            BASH_MAX_OUTPUT_DEFAULT,
            BASH_MAX_OUTPUT_UPPER_LIMIT,
        )
        .expect("invalid env value warning");
        let capped = doctor_validate_env_value(
            "TASK_MAX_OUTPUT_LENGTH",
            Some("200000"),
            TASK_MAX_OUTPUT_DEFAULT,
            TASK_MAX_OUTPUT_UPPER_LIMIT,
        )
        .expect("capped env value warning");
        let valid_prefix = doctor_validate_env_value(
            "BASH_MAX_OUTPUT_LENGTH",
            Some("42suffix"),
            BASH_MAX_OUTPUT_DEFAULT,
            BASH_MAX_OUTPUT_UPPER_LIMIT,
        );

        assert_eq!(invalid.name, "BASH_MAX_OUTPUT_LENGTH");
        assert_eq!(invalid.result.status, EnvVarValidationStatus::Invalid);
        assert_eq!(
            invalid.result.message.as_deref(),
            Some("Invalid value \"not-a-number\" (using default: 30000)")
        );
        assert_eq!(capped.name, "TASK_MAX_OUTPUT_LENGTH");
        assert_eq!(capped.result.status, EnvVarValidationStatus::Capped);
        assert_eq!(
            capped.result.message.as_deref(),
            Some("Capped from 200000 to 160000")
        );
        assert!(valid_prefix.is_none());
    }
}
