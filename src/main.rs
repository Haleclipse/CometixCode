//! Maps to: CC `main.tsx`.
//!
//! Called from [`crate::entrypoints::cli`] / [`crate::cli::dispatch`] after
//! fast-paths and `CliConfig` gating. Builds `initialState` + typed `ReplProps`,
//! creates `AppStore`, spawns MCP/LSP/statusline startup (Duty #17–18), then
//! delegates direct REPL mounting to [`crate::repl_launcher::launch_repl`] or
//! bare-resume mounting to [`crate::dialog_launchers::launch_resume_chooser`].
//!
//! Single file ≙ CC `main.tsx`. Process entry is `src/bin/cometix.rs`
//! (Rust-only glue → `entrypoints/cli`; `autobins = false` frees this path).

use crate::bootstrap;
use crate::commands;
use crate::components::spinner::Spinner;
use crate::hooks::notifs::startup::startup_notifications;
use crate::hooks::notifs::statusline::status_line_trust_blocked_notification;
use crate::interactive_helpers::{exit_with_error, show_setup_screens};
use crate::plugins;
use crate::repl_launcher::launch_repl;
use crate::screens::repl::ReplProps;
use crate::state::app_state_store::AppState;
use crate::state::store::AppStore;
use crate::utils;
use crate::utils::auth::is_claude_ai_subscriber;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::claude_in_chrome::setup::should_enable_claude_in_chrome;
use crate::utils::config::check_has_trust_dialog_accepted;
use crate::utils::config::load_global_config;
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::SettingsWithErrors;
use crate::utils::settings::get_settings_with_errors;
use crate::utils::settings::{SettingsJson, ValidationError};
use crate::utils::string_utils::{js_parse_int, js_string_to_number};
use crate::utils::thinking::{ThinkingConfig, should_enable_thinking_by_default};
use iocraft::prelude::*;
use std::sync::atomic::AtomicI32;
use std::sync::{Arc, Mutex};

/// Rust-owned launch aggregate for CC `main.tsx`'s `initialState` and the
/// `replProps` passed through `replLauncher.launchRepl`.
#[derive(Debug, PartialEq)]
struct InteractiveLaunch {
    initial_state: AppState,
    repl_props: ReplProps,
    /// CC `main.tsx:3069-3071` `resolvedInitialModel`, the SessionStart
    /// ('startup') hooks' model.
    resolved_initial_model: String,
}

/// Atomic result of CC `main.tsx`'s paired `thinkingEnabled` /
/// `thinkingConfig` startup calculation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedThinkingLaunch {
    pub(crate) enabled: bool,
    pub(crate) config: ThinkingConfig,
}

/// Maps to: CC `main.tsx:2955-3031` command/agent loading and main-thread
/// agent lookup. Definitions are one immutable startup snapshot shared by
/// AppState and `ReplProps`.
#[derive(Clone, Debug, PartialEq)]
struct ResolvedAgentLaunch {
    definitions: Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
    main_thread_agent_definition:
        Option<Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>>,
}

fn resolve_agent_launch(
    settings: &SettingsJson,
    cli: &crate::cli::CliConfig,
) -> ResolvedAgentLaunch {
    let cwd = bootstrap::state::get_original_cwd();
    let definitions = Arc::new(
        crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(&cwd),
    );
    // `agentCli ?? getInitialSettings().agent`, looked up only when truthy
    // (`main.tsx:2983-2984`): `--agent ""` neither falls back to the settings
    // agent nor looks anything up.
    let setting = cli
        .agent
        .as_deref()
        .or(settings.agent.as_deref())
        .filter(|setting| !setting.is_empty());
    let main_thread_agent_definition = setting.and_then(|setting| {
        let resolved = definitions
            .active_agents
            .iter()
            .find(|agent| agent.agent_type == setting)
            .cloned()
            .map(Arc::new);
        if resolved.is_none() {
            let available = definitions
                .active_agents
                .iter()
                .map(|agent| agent.agent_type.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            utils::debug::log_for_debugging(&format!(
                "Warning: agent \"{setting}\" not found. Available agents: {available}. Using default behavior."
            ));
        }
        resolved
    });

    ResolvedAgentLaunch {
        definitions,
        main_thread_agent_definition,
    }
}

/// Maps to: CC `main.tsx:3515-3541` startup resolution of the mutable
/// `thinkingEnabled` state and immutable `thinkingConfig` REPL prop. CC
/// computes it once for both launches: the same `thinkingConfig` goes to
/// `runHeadless` (`main.tsx:3944`), which is why the headless engine reads it
/// here too.
///
/// Step 1 uses [`should_enable_thinking_by_default`] (`utils/thinking.ts`).
/// Step 2 applies `--thinking` or deprecated max-token budget overrides.
pub(crate) fn resolve_thinking_launch(
    settings: &SettingsJson,
    cli: &crate::cli::CliConfig,
) -> ResolvedThinkingLaunch {
    // Maps to: CC `let thinkingEnabled = shouldEnableThinkingByDefault()`
    // then `thinkingConfig = thinkingEnabled !== false ? adaptive : disabled`.
    let default_enabled = should_enable_thinking_by_default(settings);
    let mut resolved = ResolvedThinkingLaunch {
        enabled: default_enabled,
        config: if default_enabled {
            ThinkingConfig::Adaptive
        } else {
            ThinkingConfig::Disabled
        },
    };

    match cli.thinking.as_deref() {
        Some("adaptive" | "enabled") => {
            resolved.enabled = true;
            resolved.config = ThinkingConfig::Adaptive;
        }
        Some("disabled") => {
            resolved.enabled = false;
            resolved.config = ThinkingConfig::Disabled;
        }
        _ => {
            // Maps to: CC `main.tsx:3526-3528` MAX_THINKING_TOKENS env (truthy,
            // `parseInt(…, 10)`) ?? `options.maxThinkingTokens`, which
            // commander produced with `.argParser(Number)` (`main.tsx:1437`).
            // A non-empty env value that parses to NaN still blocks the CLI
            // fallback.
            let env_max = crate::utils::process_env::var("MAX_THINKING_TOKENS").truthy();
            let max_thinking_tokens = match env_max.as_deref() {
                Some(value) => Some(js_parse_int(value, Some(10))),
                None => cli.max_thinking_tokens.as_deref().map(js_string_to_number),
            };
            // CC `main.tsx:3529-3540`: NaN and negative budgets match neither
            // branch and keep the first-stage result; `-0` is `=== 0`.
            if let Some(tokens) = max_thinking_tokens {
                if tokens > 0.0 {
                    resolved.enabled = true;
                    // Representation deviation: `budget_tokens` is an
                    // integer. CC keeps the Number: a fractional budget such
                    // as 1.5 goes into the request's `budget_tokens` as 1.5,
                    // where Rust sends the truncated 1. `Infinity` saturates
                    // to `i64::MAX`, which `claude.ts:1624`'s
                    // `Math.min(maxOutputTokens - 1, …)` clamp reduces to the
                    // same value CC sends.
                    resolved.config = ThinkingConfig::Enabled {
                        budget_tokens: Some(tokens as i64),
                    };
                } else if tokens == 0.0 {
                    resolved.enabled = false;
                    resolved.config = ThinkingConfig::Disabled;
                }
            }
        }
    }

    resolved
}

/// Build CC `main.tsx`'s two launch outputs in one pass so the AppState enable
/// switch and required REPL config cannot be resolved from different snapshots.
fn build_interactive_launch(
    settings: &SettingsJson,
    settings_errors: &[ValidationError],
    workspace_trusted: bool,
    cli: &crate::cli::CliConfig,
) -> anyhow::Result<InteractiveLaunch> {
    build_interactive_launch_with_system_prompts(
        settings,
        settings_errors,
        workspace_trusted,
        cli,
        None,
        None,
    )
}

fn build_interactive_launch_with_system_prompts(
    settings: &SettingsJson,
    settings_errors: &[ValidationError],
    workspace_trusted: bool,
    cli: &crate::cli::CliConfig,
    system_prompt: Option<Arc<str>>,
    append_system_prompt: Option<Arc<str>>,
) -> anyhow::Result<InteractiveLaunch> {
    let thinking = resolve_thinking_launch(settings, cli);
    let agents = resolve_agent_launch(settings, cli);
    // CC `main.tsx:3001-3002`, once per launch.
    bootstrap::state::set_main_thread_agent_type(
        agents
            .main_thread_agent_definition
            .as_ref()
            .map(|agent| agent.agent_type.clone()),
    );
    apply_launch_model_override(cli, &agents);
    // CC `main.tsx:3066-3071`, right after `setInitialMainLoopModel`.
    let resolved_initial_model = crate::utils::model::model::parse_user_specified_model(
        &bootstrap::state::get_initial_main_loop_model()
            .unwrap_or_else(crate::utils::model::model::get_default_main_loop_model),
    );
    let mut initial_state = build_initial_app_state_with_thinking(
        settings,
        settings_errors,
        workspace_trusted,
        cli,
        thinking.enabled,
        &agents,
    )?;
    // Interactive only: the headless state spreads `getDefaultAppState()`
    // (`main.tsx:3701-3725`), whose view is none.
    initial_state.expanded_view =
        initial_expanded_view(&crate::utils::config::load_global_config());
    // CC `main.tsx:4035-4038`, `:4057`: every startup opt-in (`--tools`,
    // `--brief`, `defaultView`) has fired; the brief-only view starts from
    // the result. Interactive only — the headless state has none.
    initial_state.is_brief_only =
        (utils::feature_flags::feature_enabled(utils::feature_flags::FeatureFlag::Kairos)
            || utils::feature_flags::feature_enabled(
                utils::feature_flags::FeatureFlag::KairosBrief,
            ))
            && bootstrap::state::get_user_msg_opt_in();
    // CC `main.tsx:4155-4162`: "Compute teamContext synchronously to avoid
    // useEffect setState during render" — a pane teammate's own team. The
    // KAIROS `assistantTeamContext` that would take precedence is not ported.
    initial_state.team_context =
        crate::utils::swarm::reconnection::compute_initial_team_context().map(Arc::new);
    Ok(InteractiveLaunch {
        initial_state,
        repl_props: ReplProps {
            debug: cli.debug || cli.debug_to_stderr,
            disable_slash_commands: cli.disable_slash_commands,
            system_prompt,
            append_system_prompt,
            main_thread_agent_definition: agents.main_thread_agent_definition,
            thinking_config: thinking.config,
            ..ReplProps::default()
        },
        resolved_initial_model,
    })
}

/// Assemble interactive `AppState` from merged settings (CC main.tsx ~4153).
///
/// `cli` applies Live commander overrides: `--model`, `--effort`, `--verbose`,
/// permission mode / tool allow-deny lists (CC `initialPermissionModeFromCLI` +
/// `initializeToolPermissionContext` subset).
pub fn build_initial_app_state(
    settings: &SettingsJson,
    settings_errors: &[ValidationError],
    workspace_trusted: bool,
    cli: &crate::cli::CliConfig,
) -> anyhow::Result<AppState> {
    Ok(build_interactive_launch(settings, settings_errors, workspace_trusted, cli)?.initial_state)
}

/// Maps to: CC `main.tsx:4058-4062`: the expanded view a past session left,
/// the teammate tree before the task list.
fn initial_expanded_view(
    config: &crate::utils::config::GlobalConfig,
) -> crate::state::app_state_store::ExpandedView {
    if config.show_spinner_tree.unwrap_or(false) {
        crate::state::app_state_store::ExpandedView::Teammates
    } else if config.show_expanded_todos.unwrap_or(false) {
        crate::state::app_state_store::ExpandedView::Tasks
    } else {
        crate::state::app_state_store::ExpandedView::None
    }
}

/// The headless store's `AppState` (CC `main.tsx:3701-3731`
/// `headlessInitialState`). It leaves the main-loop override alone: headless
/// launch wrote it before `runHeadless` ([`apply_headless_launch_model`]),
/// and control requests may have moved it since.
pub(crate) fn build_headless_initial_app_state(
    settings: &SettingsJson,
    settings_errors: &[ValidationError],
    workspace_trusted: bool,
    cli: &crate::cli::CliConfig,
    effective_model: Option<&str>,
) -> anyhow::Result<AppState> {
    let thinking = resolve_thinking_launch(settings, cli);
    let agents = resolve_agent_launch(settings, cli);
    let mut initial = build_initial_app_state_with_thinking(
        settings,
        settings_errors,
        workspace_trusted,
        cli,
        thinking.enabled,
        &agents,
    )?;
    // Maps to: CC `main.tsx:3713-3715`: headless takes fast mode from the
    // launch `effectiveModel`, not from the override, which a resumed agent
    // may have moved since (`restoreAgentFromSession`). CC also leaves
    // `mainLoopModel` at its default (null, `AppStateStore.ts:473`), where
    // the shared builder sets the user-specified setting — kept, registered.
    initial.fast_mode = crate::utils::fast_mode::get_initial_fast_mode_setting(
        effective_model,
        settings.fast_mode,
        settings.fast_mode_per_session_opt_in,
    );
    Ok(initial)
}

/// Maps to: CC `main.tsx:2941,3052-3071`: only an explicit CLI model or a
/// non-inherit main-thread agent model becomes the runtime override, and the
/// launch model is captured. Leaving the override undefined is significant
/// because ANTHROPIC_MODEL and saved settings must remain eligible in
/// `getUserSpecifiedModelSetting()`. Returns CC's `effectiveModel`.
fn apply_launch_model_override(
    cli: &crate::cli::CliConfig,
    agents: &ResolvedAgentLaunch,
) -> Option<String> {
    let effective_model = match cli.model.as_deref() {
        Some("default") => Some(crate::utils::model::model::get_default_main_loop_model()),
        Some(model) => Some(model.to_string()),
        None => agents
            .main_thread_agent_definition
            .as_ref()
            .and_then(|agent| agent.model.as_deref())
            .filter(|model| *model != "inherit")
            .map(crate::utils::model::model::parse_user_specified_model),
    };
    crate::bootstrap::state::set_main_loop_model_override(effective_model.clone().map(Some));
    // Maps to: CC `main.tsx:3068`
    // `setInitialMainLoopModel(getUserSpecifiedModelSetting() || null)` — `||`
    // rather than `??`, so an empty setting is captured as unset.
    crate::bootstrap::state::set_initial_main_loop_model(
        crate::utils::model::model::get_user_specified_model_setting()
            .filter(|model| !model.is_empty()),
    );
    effective_model
}

/// [`apply_launch_model_override`] for the headless launch, before
/// `runHeadless`, after the main-thread agent type is stored as on the
/// interactive launch. The result is `runHeadless`'s `userSpecifiedModel`
/// (`main.tsx:3928,3952`).
pub(crate) fn apply_headless_launch_model(
    settings: &SettingsJson,
    cli: &crate::cli::CliConfig,
) -> Option<String> {
    let agents = resolve_agent_launch(settings, cli);
    // CC `main.tsx:3001-3002`, once per launch.
    bootstrap::state::set_main_thread_agent_type(
        agents
            .main_thread_agent_definition
            .as_ref()
            .map(|agent| agent.agent_type.clone()),
    );
    apply_launch_model_override(cli, &agents)
}

fn build_initial_app_state_with_thinking(
    settings: &SettingsJson,
    settings_errors: &[ValidationError],
    workspace_trusted: bool,
    cli: &crate::cli::CliConfig,
    thinking_enabled: bool,
    agents: &ResolvedAgentLaunch,
) -> anyhow::Result<AppState> {
    let mut initial = AppState::default();
    // Maps to: CC `main.tsx` initialState `thinkingEnabled`.
    initial.thinking_enabled = Some(thinking_enabled);
    // Maps to: CC AppStateStore.ts:469 `settings: getInitialSettings()`.
    initial.settings = std::sync::Arc::new(settings.clone());

    // The launch model override is already in place
    // ([`apply_launch_model_override`]).
    initial.main_loop_model = crate::utils::model::model::get_user_specified_model_setting();
    // Maps to CC `main.tsx` initial AppState projection through
    // `getInitialAdvisorSetting()`. The feature gate intentionally keeps this
    // unset for ordinary external builds.
    initial.advisor_model = crate::utils::advisor::get_initial_advisor_setting();

    // Maps to CC main.tsx:4153 initialState assembly.
    initial.fast_mode = crate::utils::fast_mode::get_initial_fast_mode_setting(
        initial.main_loop_model.as_deref(),
        settings.fast_mode,
        settings.fast_mode_per_session_opt_in,
    );

    // Maps to: CC 2.1.198 `p4i` / `HQr`: CLI extended effort, then the
    // session-scoped ultracode seed, then the persisted effort level.
    initial.effort_value =
        crate::utils::ultracode::resolve_initial_effort_setting(cli.effort.as_deref(), settings);
    initial.ultracode = crate::utils::ultracode::consume_ultracode_setting(settings);

    // CC `main.tsx:2566-2589`: listing SendUserMessage (or its legacy name) in
    // `--tools` opts in when entitled, before the tool permission context is
    // built so the base-tools filter sees the tool as enabled.
    if (crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    )) && let Some(base_tools) = cli.tools.as_deref().filter(|tools| !tools.is_empty())
    {
        use crate::tools::brief_tool::prompt::{BRIEF_TOOL_NAME, LEGACY_BRIEF_TOOL_NAME};
        let parsed =
            crate::utils::permissions::permission_setup::parse_tool_list_from_cli(base_tools);
        if parsed
            .iter()
            .any(|name| name == BRIEF_TOOL_NAME || name == LEGACY_BRIEF_TOOL_NAME)
            && crate::tools::brief_tool::is_brief_entitled()
        {
            bootstrap::state::set_user_msg_opt_in(true);
        }
    }

    let loaded_permission_rules =
        crate::utils::permissions::permissions_loader::load_all_permission_rules_from_disk();
    // CC main.tsx:2596-2604 awaits initialization before publishing AppState.
    // L1 PORTING.md Node→tokio A4: this pre-existing synchronous launch carrier
    // waits through the canonical bridge; directory validation itself stays
    // asynchronous. Only owned argument snapshots cross the bridge.
    let permission_settings = settings.clone();
    let allowed_tools = cli.allowed_tools.clone();
    let disallowed_tools = cli.disallowed_tools.clone();
    let base_tools = cli.tools.clone();
    let add_dirs = cli
        .add_dirs
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    let init_result = crate::utils::process_runtime::block_on_from_sync(async move {
        crate::utils::permissions::permission_setup::initialize_tool_permission_context(
            &permission_settings,
            &loaded_permission_rules,
            &allowed_tools,
            &disallowed_tools,
            base_tools.as_deref(),
            &add_dirs,
        )
        .await
    })
    .ok_or_else(|| anyhow::anyhow!("failed to initialize permission startup runtime"))??;
    let mut permission_ctx = init_result.tool_permission_context;
    let (cli_mode, permission_notification) =
        crate::utils::permissions::permission_setup::initial_permission_mode_from_cli(
            cli.permission_mode.as_deref(),
            cli.dangerously_skip_permissions,
        );

    // Maps to: CC main.tsx `setAutoModeFlagCli(true)` intent signal.
    if crate::utils::permissions::permission_setup::is_transcript_classifier_feature_enabled()
        && (cli.permission_mode.as_deref() == Some("auto")
            || cli_mode == crate::types::permissions::PermissionMode::Auto
            || (cli.permission_mode.is_none()
                && crate::utils::permissions::permission_setup::is_default_permission_mode_auto(
                    settings,
                )))
    {
        crate::utils::permissions::auto_mode_state::set_auto_mode_flag_cli(true);
    }

    // Apply resolved mode with transition side effects (CC transitionPermissionMode
    // then assign mode). Bare `mode = cli_mode` skips setAutoModeActive / strip /
    // restore when CLI overrides settings.
    if cli_mode != permission_ctx.mode {
        use crate::utils::permissions::permission_mode::permission_mode_internal_name;
        use crate::utils::permissions::permission_setup::{
            is_auto_mode_gate_enabled, transition_permission_mode,
        };
        let from = permission_mode_internal_name(permission_ctx.mode);
        let to = permission_mode_internal_name(cli_mode);
        let mut next = transition_permission_mode(from, to, &permission_ctx);
        if cli_mode == crate::types::permissions::PermissionMode::Auto
            && !is_auto_mode_gate_enabled()
        {
            next.mode = crate::types::permissions::PermissionMode::Default;
        } else {
            next.mode = cli_mode;
        }
        permission_ctx = next;
    } else if cli_mode == crate::types::permissions::PermissionMode::Auto {
        // Settings already Auto — ensure active + strip after full rule load.
        if crate::utils::permissions::permission_setup::is_auto_mode_gate_enabled() {
            crate::utils::permissions::auto_mode_state::set_auto_mode_active(true);
            permission_ctx = crate::utils::permissions::permission_setup::strip_dangerous_permissions_for_auto_mode(
                &permission_ctx,
            );
        } else {
            permission_ctx.mode = crate::types::permissions::PermissionMode::Default;
            crate::utils::permissions::auto_mode_state::set_auto_mode_active(false);
        }
    }

    if cli.dangerously_skip_permissions
        && !crate::utils::permissions::permission_setup::is_bypass_permissions_mode_disabled()
    {
        permission_ctx.is_bypass_permissions_mode_available = true;
    }
    // CC main.tsx:2630-2634: warnings are stderr output, not model context or
    // notifications. Fatal initialization errors returned above stop startup.
    for warning in init_result.warnings {
        eprintln!("{warning}");
    }
    initial.set_tool_permission_context(permission_ctx);

    // Maps to: CC main.tsx `verbose: verbose ?? getGlobalConfig().verbose ?? false`.
    let global_config = load_global_config();
    initial.verbose = if cli.verbose {
        true
    } else {
        global_config.verbose.unwrap_or(false)
    };
    // Cometix extension (no CC counterpart) — user-authorized L2 (v3 ruling,
    // 2026-08-01); follows the CC verbose pattern (AppStateStore.ts:91).
    // Unwraps mirror the authoritative factory defaults (both true); the merge
    // path fills disk-absent keys from the factory, so these are safety nets.
    initial.expand_thinking = global_config.expand_thinking.unwrap_or(true);
    initial.expand_collapsed_read_search =
        global_config.expand_collapsed_read_search.unwrap_or(true);
    // Maps to: CC main.tsx:4069-4070 resolved agent + definitions fields.
    initial.agent_definitions = agents.definitions.clone();
    initial.agent = agents
        .main_thread_agent_definition
        .as_ref()
        .map(|agent| agent.agent_type.clone());
    if let Some(agent_type) = initial.agent.as_deref() {
        // Maps to: CC `saveAgentSetting(mainThreadAgentDefinition.agentType)`.
        crate::utils::session_storage::save_agent_setting(agent_type);
    }
    // Maps to: CC getDefaultAppState `promptSuggestionEnabled` through
    // `shouldEnablePromptSuggestion()` (env > GrowthBook > mode/team > setting).
    initial.prompt_suggestion_enabled = crate::services::prompt_suggestion::prompt_suggestion::should_enable_prompt_suggestion_with_snapshots(
        settings.prompt_suggestion_enabled,
        crate::bootstrap::state::get_is_non_interactive_session(),
        crate::utils::agent_swarms_enabled::is_agent_swarms_enabled()
            && crate::utils::teammate::is_teammate(),
        crate::utils::process_env::var("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION")
            .as_deref(),
    );
    // Maps to: CC main.tsx initialState notifications seeding.
    let mut notifications = startup_notifications(settings, settings_errors);
    if let Some(notification) = status_line_trust_blocked_notification(settings, workspace_trusted)
    {
        notifications.queue.push(notification);
    }
    if let Some(text) = permission_notification {
        notifications
            .queue
            .push(crate::context::notifications::Notification::text(
                "cli-permission-mode",
                text,
                crate::context::notifications::NotificationPriority::High,
            ));
    }
    initial.notifications = std::sync::Arc::new(notifications);
    Ok(initial)
}

/// Strongly-typed startup projection of CC `dynamicMcpConfig` and
/// `strictMcpConfig`. Discovery remains asynchronous.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct McpStartupConfig {
    pub dynamic: indexmap::IndexMap<String, crate::services::mcp::types::ScopedMcpServerConfig>,
    pub strict: bool,
    pub bare: bool,
}

pub fn resolve_mcp_startup_config(
    cli: &crate::cli::CliConfig,
) -> Result<(McpStartupConfig, Vec<String>), String> {
    resolve_mcp_startup_config_with_enterprise(
        cli,
        crate::services::mcp::config::does_enterprise_mcp_config_exist_readonly(),
    )
}

fn resolve_mcp_startup_config_with_enterprise(
    cli: &crate::cli::CliConfig,
    enterprise_exists: bool,
) -> Result<(McpStartupConfig, Vec<String>), String> {
    let parsed = crate::services::mcp::config::parse_dynamic_mcp_configs_readonly(&cli.mcp_config);
    if !parsed.errors.is_empty() {
        return Err(format!(
            "Error: Invalid MCP configuration:\n{}",
            crate::services::mcp::config::format_dynamic_mcp_config_errors(&parsed.errors)
        ));
    }

    // CC `main.tsx:2282-2302`: SDK hosts own their naming, so only non-SDK
    // names are reserved; Computer Use's under `feature('CHICAGO_MCP')`.
    let non_sdk_config_names = parsed
        .servers
        .iter()
        .filter(|(_, config)| config.transport != crate::services::mcp::types::Transport::Sdk)
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    if non_sdk_config_names.iter().any(|name| {
        crate::services::mcp::normalization::normalize_name_for_mcp(name) == "claude-in-chrome"
    }) {
        return Err(
            "Error: Invalid MCP configuration: \"claude-in-chrome\" is a reserved MCP name."
                .to_string(),
        );
    } else if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ChicagoMcp,
    ) && non_sdk_config_names
        .iter()
        .any(|name| crate::utils::computer_use::common::is_computer_use_mcp_server(name))
    {
        return Err(format!(
            "Error: Invalid MCP configuration: \"{}\" is a reserved MCP name.",
            crate::utils::computer_use::common::COMPUTER_USE_MCP_SERVER_NAME
        ));
    }
    if enterprise_exists && cli.strict_mcp_config {
        return Err(
            "You cannot use --strict-mcp-config when an enterprise MCP config is present"
                .to_string(),
        );
    }
    if enterprise_exists
        && parsed
            .servers
            .values()
            .any(|config| config.transport != crate::services::mcp::types::Transport::Sdk)
    {
        return Err(
            "You cannot dynamically configure MCP servers when an enterprise MCP config is present"
                .to_string(),
        );
    }

    let warnings = if parsed.blocked.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "Warning: MCP {} blocked by enterprise policy: {}",
            if parsed.blocked.len() == 1 {
                "server"
            } else {
                "servers"
            },
            parsed.blocked.join(", ")
        )]
    };
    Ok((
        McpStartupConfig {
            dynamic: parsed.servers,
            strict: cli.strict_mcp_config,
            bare: cli.bare,
        },
        warnings,
    ))
}

// `refresh_runtime_mcp_state_after_mcpjson_approval` deleted at P5 G10.
//
// It ran during the setup phase and wrote the main store, which is the last
// thing Contract B clause 4 requires to be silent before adoption. CC has no
// counterpart: `mcpServerApproval.tsx:30/38` mounts the dialog under its OWN
// `<AppStateProvider>` and `onDone` only resolves the promise, so the approval
// never touches the main store. The approved set reaches the session because
// the REPL-mounted `useManageMCPConnections` reads the configs after setup
// finishes: the dialogs write the local settings through
// `updateSettingsForSource`, and `use_manage_mcp_connections` picks the
// result up at REPL mount.

/// Maps to CC `main.tsx:3691-3699` `commandsHeadless`: headless mode runs
/// every prompt command that does not opt out, and the local commands that
/// opt in; `--disable-slash-commands` leaves none.
pub(crate) fn headless_commands(
    commands: &[crate::commands::Command],
    disable_slash_commands: bool,
) -> Vec<crate::commands::Command> {
    if disable_slash_commands {
        return Vec::new();
    }
    commands
        .iter()
        .filter(|command| match command.kind {
            crate::commands::CommandKind::Prompt => !command.disable_non_interactive,
            crate::commands::CommandKind::Local => command.supports_non_interactive,
            crate::commands::CommandKind::LocalUi => false,
        })
        .cloned()
        .collect()
}

/// Maps to CC `initializeLspServerManager()` after workspace trust.
pub fn initialize_lsp_if_trusted(workspace_trusted: bool) {
    if workspace_trusted {
        crate::services::lsp::manager::initialize_lsp_server_manager();
    }
}

/// Start the process-wide settings change detector.
///
/// Maps to: CC `main.tsx:689` `void settingsChangeDetector.initialize()`,
/// inside `startDeferredPrefetches()`. In interactive mode CC calls that from
/// `renderAndRun` (`interactiveHelpers.tsx:142`), after `showSetupScreens`, so
/// the detector starts once setup and trust are done. The call sits in the
/// retained setup phase's completion (`Main`). Started any earlier, an
/// external settings edit during onboarding would fan out, and re-apply the
/// settings env, before trust. The AppState side of it is the
/// Provider-scoped subscription (`AppState.tsx:104-110`), which keeps one
/// fan-out with a single cache reset per change.
///
/// Everything else this function used to spawn moved to its mount at P5 G10,
/// because each one is a mounted effect at the source and spawning it here
/// raced `AppStateProvider`'s `bind_on_change` on a multi-threaded runtime:
/// - MCP connect -> `use_manage_mcp_connections`, called from `Repl`
///   (CC `<MCPConnectionManager>` in `REPL.tsx:6134-6138`).
/// - LSP notifications -> `use_lsp_initialization_notification`, called from
///   `Repl` (CC calls `useLspInitializationNotification()` there).
/// - Statusline -> `components::status_line::use_status_line_update`
///   (CC `StatusLine.tsx` is render and update in one component). That one was
///   also a functional fix: computing it once from a launch snapshot left the
///   status line stale for the whole session.
pub fn start_settings_change_detector() {
    // CC `startDeferredPrefetches` returns early in bare mode (`main.tsx:651-661`),
    // and `initialize()` in remote mode (`changeDetector.ts:84`).
    // `CLAUDE_CODE_EXIT_AFTER_FIRST_RENDER`, the other early return, is not
    // ported.
    if crate::utils::env_utils::is_bare_mode() || crate::bootstrap::state::get_is_remote_mode() {
        return;
    }
    #[cfg(not(test))]
    crate::utils::settings::change_detector::initialize();
}

/// Maps to: CC `main.tsx` `TeammateOptions`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeammateOptions {
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub team_name: Option<String>,
    pub agent_color: Option<String>,
    pub plan_mode_required: Option<bool>,
    pub parent_session_id: Option<String>,
    pub teammate_mode: Option<utils::swarm::backends::teammate_mode_snapshot::TeammateMode>,
    pub agent_type: Option<String>,
}

/// Maps to: CC `main.tsx#extractTeammateOptions`.
pub fn extract_teammate_options(argv: &[String]) -> Result<TeammateOptions, String> {
    let teammate_mode =
        match utils::cli_args::eager_parse_cli_flag("--teammate-mode", argv.iter().cloned())
            .as_deref()
        {
            Some("auto") => {
                Some(utils::swarm::backends::teammate_mode_snapshot::TeammateMode::Auto)
            }
            Some("tmux") => {
                Some(utils::swarm::backends::teammate_mode_snapshot::TeammateMode::Tmux)
            }
            Some("in-process") => {
                Some(utils::swarm::backends::teammate_mode_snapshot::TeammateMode::InProcess)
            }
            Some(value) => {
                return Err(format!(
                    "Error: --teammate-mode must be one of auto, tmux, or in-process (got {value})"
                ));
            }
            None => None,
        };

    Ok(TeammateOptions {
        agent_id: utils::cli_args::eager_parse_cli_flag("--agent-id", argv.iter().cloned()),
        agent_name: utils::cli_args::eager_parse_cli_flag("--agent-name", argv.iter().cloned()),
        team_name: utils::cli_args::eager_parse_cli_flag("--team-name", argv.iter().cloned()),
        agent_color: utils::cli_args::eager_parse_cli_flag("--agent-color", argv.iter().cloned()),
        plan_mode_required: argv
            .iter()
            .any(|arg| arg == "--plan-mode-required")
            .then_some(true),
        parent_session_id: utils::cli_args::eager_parse_cli_flag(
            "--parent-session-id",
            argv.iter().cloned(),
        ),
        teammate_mode,
        agent_type: utils::cli_args::eager_parse_cli_flag("--agent-type", argv.iter().cloned()),
    })
}

/// Maps to: CC `main.tsx` teammate identity setup before `setup()`.
pub fn configure_teammate_from_cli(argv: &[String]) -> Result<(), String> {
    if !utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        return Ok(());
    }

    let teammate_opts = extract_teammate_options(argv)?;
    let has_any_identity = teammate_opts.agent_id.is_some()
        || teammate_opts.agent_name.is_some()
        || teammate_opts.team_name.is_some();
    let has_all_identity = teammate_opts.agent_id.is_some()
        && teammate_opts.agent_name.is_some()
        && teammate_opts.team_name.is_some();

    if has_any_identity && !has_all_identity {
        return Err(
            "Error: --agent-id, --agent-name, and --team-name must all be provided together"
                .to_string(),
        );
    }

    if has_all_identity {
        utils::teammate::set_dynamic_team_context(Some(utils::teammate::DynamicTeamContext {
            agent_id: teammate_opts.agent_id.expect("checked above"),
            agent_name: teammate_opts.agent_name.expect("checked above"),
            team_name: teammate_opts.team_name.expect("checked above"),
            color: teammate_opts.agent_color,
            plan_mode_required: teammate_opts.plan_mode_required.unwrap_or(false),
            parent_session_id: teammate_opts.parent_session_id,
        }));
    }

    if let Some(mode) = teammate_opts.teammate_mode {
        utils::swarm::backends::teammate_mode_snapshot::set_cli_teammate_mode_override(mode);
    }

    // Maps to: CC `main.tsx` `storedTeammateOpts?.agentType` prompt addendum seam.
    let _agent_type_for_future_system_prompt_addendum = teammate_opts.agent_type;

    Ok(())
}

/// Maps to CC `main.tsx#loadSettingsFromFlag`.
fn load_settings_from_flag(settings_value: &str) -> Result<(), String> {
    use sha2::Digest;

    use crate::utils::string_utils::JsTrim;

    let trimmed = settings_value.js_trim();
    let path = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        serde_json::from_str::<serde_json::Value>(trimmed)
            .map_err(|_| "Error: Invalid JSON provided to --settings".to_string())?;
        // CC `tempfile.ts:24-30`: the hex SHA-256 cut to 16 characters
        // (8 bytes). The path lands in the sandbox's write denies, and so in
        // the Bash tool description.
        let digest = sha2::Sha256::digest(trimmed.as_bytes());
        let hash = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        // CC `tempfile.ts:30` `join(tmpdir(), …)`.
        let path = crate::utils::node_os::tmpdir().join(format!("claude-settings-{hash}.json"));
        // CC `main.tsx:761`: `Error processing settings: …`.
        std::fs::write(&path, trimmed)
            .map_err(|error| format!("Error processing settings: {error}"))?;
        path
    } else {
        // CC `main.tsx:734-752`: `safeResolvePath(getFsImplementation(),
        // settingsFile)` on the value as given (not the trimmed text), then a
        // read to validate. Its Node-semantics realpath keeps Windows paths
        // free of the `\\?\` prefix std `canonicalize` adds, which the
        // flagSettings rule root (the file's directory) is compared against
        // literally; UNC paths are left alone before any filesystem access.
        let resolved = crate::utils::fs_operations::safe_resolve_path(
            crate::utils::fs_operations::get_fs_implementation().as_ref(),
            std::path::Path::new(settings_value),
        )
        .resolved_path;
        match std::fs::read_to_string(&resolved) {
            Ok(_) => resolved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "Error: Settings file not found: {}",
                    resolved.display()
                ));
            }
            Err(error) => return Err(format!("Error processing settings: {error}")),
        }
    };
    bootstrap::state::set_flag_settings_path(Some(path));
    Ok(())
}

/// Maps to CC `main.tsx#loadSettingSourcesFromFlag`.
fn load_setting_sources_from_flag(setting_sources_arg: &str) -> Result<(), String> {
    let sources = utils::settings::constants::parse_setting_sources_flag(setting_sources_arg)?
        .into_iter()
        .map(|source| match source {
            utils::settings::SettingSource::User => "userSettings",
            utils::settings::SettingSource::Project => "projectSettings",
            utils::settings::SettingSource::Local => "localSettings",
            _ => unreachable!("flag parser only returns editable sources"),
        })
        .map(str::to_string)
        .collect();
    bootstrap::state::set_allowed_setting_sources(sources);
    Ok(())
}

/// Maps to CC `main.tsx#eagerLoadSettings`.
fn eager_load_settings<I, S>(argv: I) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let argv = argv.into_iter().map(Into::into).collect::<Vec<_>>();
    if let Some(settings_value) =
        utils::cli_args::eager_parse_cli_flag("--settings", argv.iter().cloned())
    {
        load_settings_from_flag(&settings_value)?;
    }
    if let Some(setting_sources_arg) =
        utils::cli_args::eager_parse_cli_flag("--setting-sources", argv.iter().cloned())
    {
        load_setting_sources_from_flag(&setting_sources_arg)?;
    }
    Ok(())
}

/// Rust startup adapter that applies argv-backed startup state shared by the
/// interactive and headless entry paths. Named settings behavior remains in
/// `eager_load_settings`; this adapter owns only cross-entrypoint sequencing.
pub fn apply_live_startup_flags(argv: &[String]) -> Result<(), String> {
    eager_load_settings(argv.iter().cloned())?;
    let add_dirs = utils::cli_args::eager_parse_cli_flag_values("--add-dir", argv.iter().cloned())
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    bootstrap::state::set_additional_directories_for_claude_md(add_dirs);
    if let Some(agents_json) =
        utils::cli_args::eager_parse_cli_flag("--agents", argv.iter().cloned())
    {
        let parsed_agents = serde_json::from_str::<serde_json::Value>(&agents_json).ok();
        bootstrap::state::set_cli_agents_json(parsed_agents);
    }
    let inline_plugins =
        utils::cli_args::eager_parse_cli_flag_repeated("--plugin-dir", argv.iter().cloned())
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
    bootstrap::state::set_inline_plugins(inline_plugins);
    // CC `cli/handlers/plugins.ts:105` and the like:
    // `if (options.cowork) setUseCoworkPlugins(true)`. CC takes `--cowork`
    // only on the plugin and marketplace subcommands (`main.tsx:5797-5799`);
    // this port accepts it on any command.
    if argv
        .iter()
        .any(|arg| arg == "--cowork" || arg == "--cowork=true")
    {
        bootstrap::state::set_use_cowork_plugins(true);
    }
    Ok(())
}

#[derive(Props)]
struct MainProps {
    app_store: AppStore,
    startup_settings: Arc<SettingsWithErrors>,
    /// CC `main.tsx:2338-2340` `enableClaudeInChrome`, worked out before
    /// setup and handed to `showSetupScreens` (`:3250-3257`).
    claude_in_chrome: bool,
    /// CC `main.tsx:2949-2961` `commands`: loaded before `showSetupScreens`,
    /// which hands them to TrustDialog (`:3250-3254`), and the same list
    /// `launchRepl` gets.
    commands: Arc<Vec<crate::commands::Command>>,
    repl_props: ReplProps,
    /// CC `main.tsx:3069-3071` `resolvedInitialModel`, computed with the
    /// launch: the SessionStart('startup') hooks' model.
    resolved_initial_model: Option<String>,
    session_launch: commands::resume::CliSessionLaunch,
    resume_filter_by_pr: Option<crate::screens::resume_conversation::ResumeFilterByPr>,
    mcp_startup: Arc<McpStartupConfig>,
    /// CC `options.brief`, read again by the post-setup `maybeActivateBrief`
    /// calls (`main.tsx:4279`, `:5092`, `:5134`).
    brief: bool,
    /// Rust process adapter for CC `exitWithError(..., exitCode: 1)`.
    exit_code: Arc<AtomicI32>,
}

impl Default for MainProps {
    fn default() -> Self {
        Self {
            app_store: AppStore::new(AppState::default(), None),
            startup_settings: Arc::new(SettingsWithErrors {
                settings: SettingsJson::default(),
                errors: Vec::new(),
                policy_settings: None,
            }),
            claude_in_chrome: false,
            commands: Arc::new(Vec::new()),
            repl_props: ReplProps::default(),
            resolved_initial_model: None,
            session_launch: commands::resume::CliSessionLaunch::None,
            resume_filter_by_pr: None,
            mcp_startup: Arc::new(McpStartupConfig::default()),
            brief: false,
            exit_code: Arc::new(AtomicI32::new(0)),
        }
    }
}

/// The message a launch exits with after the organization check (CC
/// `main.tsx:3336-3338`, `:3686-3689`): an invalid organization's, or the
/// check's error, where CC's `await validateForceLoginOrg()` would throw out
/// of the action.
pub(crate) fn org_validation_failure(
    result: Option<&Result<crate::utils::auth::OrgValidationResult, String>>,
) -> Option<String> {
    match result? {
        Ok(crate::utils::auth::OrgValidationResult::Valid) => None,
        Ok(crate::utils::auth::OrgValidationResult::Invalid { message }) => Some(message.clone()),
        Err(error) => Some(error.clone()),
    }
}

/// Maps to: CC `main.tsx:4240-4310` (`--continue`) and `:4570-4626`,
/// `:5000-5052` (`--resume <value>`), inline in main's action handler: the
/// conversation a CLI launch resumes, processed for the REPL. A UUID is the
/// session ID; otherwise the one exact custom-title match is the log, and
/// anything else is `Ok(None)`, the picker searching for the value. `Err` is
/// the `exitWithError` message.
fn restore_cli_session_launch(
    launch: commands::resume::CliSessionLaunch,
    initial_agent: Option<Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>>,
    agent_definitions: Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
) -> Result<Option<utils::session_restore::ProcessedResume>, String> {
    use utils::conversation_recovery::{ResumeSource, load_conversation_for_resume};
    let (result, resumed_id) = match launch {
        // CC `main.tsx:4250-4262`.
        commands::resume::CliSessionLaunch::Continue => (
            load_conversation_for_resume(None, None)
                .ok_or_else(|| "No conversation found to continue".to_string())?,
            None,
        ),
        commands::resume::CliSessionLaunch::Resume { value } => {
            let (session_id, source) = if utils::session_storage::validate_uuid(&value) {
                (value.clone(), ResumeSource::SessionId(value))
            } else {
                let matches = utils::session_storage::search_sessions_by_custom_title(
                    &value,
                    Some(utils::session_storage::SearchSessionsByCustomTitleOptions {
                        exact: true,
                        limit: None,
                    }),
                );
                let [log] = matches.as_slice() else {
                    return Ok(None);
                };
                // Unreachable: the search only returns logs with a session ID.
                let Some(session_id) = utils::session_storage::get_session_id_from_log(log) else {
                    return Ok(None);
                };
                (session_id, ResumeSource::Log(log.clone()))
            };
            let mut result = load_conversation_for_resume(Some(source), None)
                .ok_or_else(|| format!("No conversation found with session ID: {session_id}"))?;
            result.entrypoint = Some(crate::types::command::ResumeEntrypoint::CliFlag);
            (result, Some(session_id))
        }
        _ => unreachable!("only continue/direct resume reaches restore worker"),
    };
    utils::session_restore::process_resumed_conversation(result, initial_agent, agent_definitions)
        .map(Some)
        // CC `main.tsx:5045-5052`.
        .map_err(|error| match resumed_id {
            Some(session_id) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error));
                format!("Failed to resume session {session_id}")
            }
            None => error,
        })
}

/// Retained-mode mapping of the awaited interactive tail in CC `main.tsx`:
/// `showSetupScreens → loadConversationForResume/processResumedConversation
/// → replLauncher.launchRepl` (or `dialogLaunchers.launchResumeChooser`).
#[component]
fn Main(props: &MainProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    // Maps to: CC ink/components/App.tsx:304-310 + termio/csi.ts:301.
    // Configure the framework root to push CSI >1u, not iocraft's generic
    // REPORT_EVENT_TYPES default: Kitty encodes both Esc press and release
    // as bare ESC under flag 2, so Crossterm sees two Press events per tap.
    hooks
        .use_context_mut::<SystemContext>()
        .set_keyboard_enhancement_flags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);

    let mut setup_complete = hooks.use_state(|| false);
    let mut plugin_hooks_loaded = hooks.use_state(|| false);
    // CC `main.tsx:3486` `hooksPromise`, kicked once.
    let mut session_start_hooks = hooks.use_state(|| {
        Option::<Option<crate::hooks::use_deferred_hook_messages::PendingHookMessages>>::None
    });
    let mut resolved_initial_tools =
        hooks.use_state(|| Option::<Arc<Vec<crate::types::tools::Tool>>>::None);
    let mut resume_started = hooks.use_state(|| false);
    let mut resume_caches_cleared = hooks.use_state(|| false);
    // The post-setup `maybeActivateBrief` runs once, as CC's awaited tail does.
    let mut brief_activated = hooks.use_state(|| false);
    let mut resume_worktree_paths = hooks.use_state(|| Option::<Vec<String>>::None);
    let mut resume_picker_requested = hooks.use_state(|| false);
    let mut resumed_repl_props = hooks.use_state(|| Option::<ReplProps>::None);
    let mut resume_error = hooks.use_state(|| Option::<String>::None);
    // The source Ink clipboard imports the application process executor. The
    // iocraft replacement receives that dependency once for this retained root;
    // all child output handles share the same clipboard probe cache.
    let (clipboard_stdout, _) = hooks.use_output();
    let clipboard = hooks.use_const(move || {
        iocraft::Clipboard::new(Arc::new(
            crate::utils::exec_file_no_throw::ExecFileClipboardBackend,
        ))
        .with_output(clipboard_stdout)
    });
    let restore_channel = hooks.use_const(|| {
        Arc::new(async_channel::unbounded::<
            Result<Option<crate::utils::session_restore::ProcessedResume>, String>,
        >())
    });
    let restore_tx = restore_channel.0.clone();
    let restore_rx = restore_channel.1.clone();
    // CC `main.tsx:3332-3338`: after setup, the active token's organization
    // checked against the policy's forceLoginOrgUUID before the REPL starts.
    let mut org_validation_started = hooks.use_state(|| false);
    let mut org_validation =
        hooks.use_state(|| Option::<Result<crate::utils::auth::OrgValidationResult, String>>::None);
    let org_validation_channel = hooks.use_const(|| {
        Arc::new(async_channel::bounded::<
            Result<crate::utils::auth::OrgValidationResult, String>,
        >(1))
    });
    hooks.use_future({
        let org_validation_rx = org_validation_channel.1.clone();
        async move {
            if let Ok(result) = org_validation_rx.recv().await {
                org_validation.set(Some(result));
            }
        }
    });

    hooks.use_future({
        let app_store = props.app_store.clone();
        let base_repl_props = props.repl_props.clone();
        async move {
            while let Ok(restored) = restore_rx.recv().await {
                match restored {
                    Ok(Some(processed)) => {
                        app_store.replace_with(|state| processed.apply_to_app_state(state));
                        let mut repl_props = base_repl_props.clone();
                        repl_props.apply_processed_resume(&processed);
                        resumed_repl_props.set(Some(repl_props));
                    }
                    Ok(None) => resume_picker_requested.set(true),
                    Err(error) => resume_error.set(Some(error)),
                }
            }
        }
    });
    // Keep all iocraft hooks above retained phase branching. React has the same
    // rule; violating it caused the bare `-r` loading→selector panic.

    // Maps to: CC `main.tsx` awaiting `loadPluginHooks()` after setup and
    // before SessionStart/REPL launch. Registered hooks remain separate from
    // the settings hook snapshot.
    if setup_complete.get() && !plugin_hooks_loaded.get() {
        let policy =
            crate::utils::hooks::hooks_config_snapshot::load_hooks_config_from_settings_sources();
        if !policy.allow_managed_hooks_only && !policy.disable_all_hooks {
            if let Err(error) = crate::utils::plugins::load_plugin_hooks::load_plugin_hooks() {
                crate::utils::debug::log_for_debugging(&format!(
                    "Warning: Failed to load plugin hooks after setup: {error}"
                ));
            }
        }
        crate::utils::plugins::load_plugin_hooks::setup_plugin_hook_hot_reload();
        plugin_hooks_loaded.set(true);
    }

    // Maps to CC `main.tsx:3481-3497`: after setup a fresh session starts its
    // SessionStart('startup') hooks with the main-thread agent's type and the
    // launch model, in parallel with the rest of the launch, and the REPL
    // gets them still pending (`:5126-5131`). `--continue` and `--resume`
    // (the picker included) run 'resume' in the loader instead; print and
    // `--init`/`--init-only`/`--maintenance` never reach this launch. They
    // start once the organization check passed (`:3335` comes first).
    if setup_complete.get()
        && plugin_hooks_loaded.get()
        && session_start_hooks.read().is_none()
        && matches!(
            org_validation.read().as_ref(),
            Some(Ok(crate::utils::auth::OrgValidationResult::Valid))
        )
    {
        let pending = matches!(
            &props.session_launch,
            commands::resume::CliSessionLaunch::None
        )
        .then(|| {
            let agent_type = props
                .repl_props
                .main_thread_agent_definition
                .as_ref()
                .map(|agent| agent.agent_type.clone());
            let model = props.resolved_initial_model.clone();
            let (sender, receiver) = futures::channel::oneshot::channel();
            let run =
                crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async move {
                    let _ = sender.send(
                        crate::utils::session_start::process_session_start_hooks(
                            "startup",
                            None,
                            agent_type.as_deref(),
                            model.as_deref(),
                        )
                        .await,
                    );
                });
            // CC's promise runs on Node's one process loop; detached work
            // goes to the process runtime here (PORTING A3).
            if let Some(handle) = crate::utils::process_runtime::runtime_handle_for_detached_work()
            {
                handle.spawn(run);
            } else {
                std::thread::spawn(move || crate::services::hooks::block_on_hook_future(run));
            }
            crate::hooks::use_deferred_hook_messages::PendingHookMessages::new(async move {
                receiver.await.unwrap_or_default()
            })
        });
        session_start_hooks.set(Some(pending));
    }

    // The commands came with the props (loaded before setup, CC
    // `main.tsx:2949-2961`). Interactive startup intentionally does not wait
    // for MCP discovery: `initialTools` stays the launcher-provided array
    // (normally empty); connection updates populate flat
    // AppState.mcp.tools/commands later.
    if setup_complete.get() && plugin_hooks_loaded.get() && resolved_initial_tools.read().is_none()
    {
        resolved_initial_tools.set(Some(props.repl_props.initial_tools.clone()));
    }

    // Maps to CC `main.tsx:3307-3338`, after setup. Skipping a `/login`
    // prompt just handled by onboarding (`:3308-3310`) has nothing to skip:
    // the port's interactive launch does not carry the CLI prompt. After an
    // onboarding CC refreshes the auth-dependent services (`:3312-3330`):
    // the remotely managed settings, the policy limits, the user cache,
    // GrowthBook and the trusted device — not ported, or with nothing to
    // refresh, as after /login (`commands/login/login.rs`). Then the
    // organization check, whose failure exits (`exitWithError`).
    if setup_complete.get() && !org_validation_started.get() {
        org_validation_started.set(true);
        let org_validation_tx = org_validation_channel.0.clone();
        let run =
            crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async move {
                use futures::FutureExt as _;
                // A panic is the check's failure too, not a launch left waiting.
                let result =
                    std::panic::AssertUnwindSafe(crate::utils::auth::validate_force_login_org())
                        .catch_unwind()
                        .await
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("the organization check panicked")))
                        .map_err(|error| format!("{error:#}"));
                let _ = org_validation_tx.send(result).await;
            });
        // As the SessionStart hooks above: the process runtime, or a thread
        // of its own where none is published (PORTING A3).
        if let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() {
            runtime.spawn(run);
        } else {
            std::thread::spawn(move || crate::services::hooks::block_on_hook_future(run));
        }
    }

    if setup_complete.get()
        && !resume_caches_cleared.get()
        && !matches!(
            &props.session_launch,
            commands::resume::CliSessionLaunch::None
        )
    {
        commands::clear::caches::clear_session_caches(&std::collections::HashSet::new());
        resume_caches_cleared.set(true);
    }

    let phase = if !setup_complete.get() {
        // Contract B clause 4b: the setup phase runs before the provider mounts,
        // so it receives settings as an explicit input instead of reading the
        // store from an ambient context.
        let commands = props.commands.clone();
        show_setup_screens(
            props.startup_settings.clone(),
            commands,
            props.claude_in_chrome,
            {
                let store = props.app_store.clone();
                // CC `main.tsx:3250` `onboardingShown`: what CC does with it — the
                // `/login` prompt skip and the auth refreshes (`:3307-3330`) —
                // has nothing to act on here (see the organization check below).
                move |_onboarding_shown: bool| {
                    // Maps to CC `main.tsx:4050` — `initialState` (including
                    // `settings: getInitialSettings()`) is built AFTER
                    // `await showSetupScreens()` (:3250). Cometix's retained
                    // launch phase builds the store BEFORE setup, so the
                    // source's post-setup settings read is replayed here, at the same
                    // point in the sequence. Without it the adopted root
                    // carries the pre-setup snapshot and every setup-screen
                    // write (onboarding theme, trust, MCP approval) is lost.
                    //
                    // The explicit cache reset is STRONGER than CC, which
                    // relies on its write path having invalidated the cache.
                    // Cometix's setup-screen write paths have not all been
                    // audited against `update_settings_for_source`, so the
                    // reset makes the reconciliation independent of that
                    // audit; narrowing it is follow-up work, not a behaviour
                    // difference (a reset can only cost one disk read).
                    crate::utils::settings::settings_cache::reset_settings_cache();
                    let fresh = Arc::new(crate::utils::settings::get_initial_settings());
                    store.replace_with(|state| state.settings = fresh);

                    // Maps to CC main.tsx background startup prefetches: quota
                    // traffic starts only after setup/trust and remains off the
                    // retained frame.
                    crate::services::claude_ai_limits::spawn_quota_status_preflight();
                    // CC `renderAndRun` → `startDeferredPrefetches()`
                    // (`interactiveHelpers.tsx:142`, `main.tsx:689`): after setup.
                    start_settings_change_detector();
                    setup_complete.set(true)
                }
            },
        )
    } else if let Some(message) = org_validation_failure(org_validation.read().as_ref()) {
        // Maps to CC `main.tsx:3336-3338` `exitWithError(root, message)`.
        exit_with_error(&mut hooks.use_context_mut::<SystemContext>(), message)
    } else if resolved_initial_tools.read().is_none() || org_validation.read().is_none() {
        element! {
            View(flex_direction: FlexDirection::Row) {
                Spinner
                Text(content: " Loading commands…".to_string(), wrap: TextWrap::NoWrap)
            }
        }
        .into_any()
    } else {
        let commands = props.commands.clone();
        let initial_tools = resolved_initial_tools
            .read()
            .clone()
            .expect("initial tools resolved before launcher phase");
        let mut launch_repl_props = props.repl_props.clone();
        launch_repl_props.commands = commands.clone();
        launch_repl_props.initial_tools = initial_tools.clone();
        // CC `REPL.tsx:6136-6137` hands these to `<MCPConnectionManager>`; the
        // REPL owns the connection effect, so the startup config rides down as
        // a REPL prop rather than being captured by a pre-mount spawn.
        launch_repl_props.mcp_startup = Some(props.mcp_startup.clone());
        let should_open_picker = matches!(
            &props.session_launch,
            commands::resume::CliSessionLaunch::OpenPicker { .. }
        ) || (matches!(
            &props.session_launch,
            commands::resume::CliSessionLaunch::Resume { .. }
        ) && resume_picker_requested.get());

        if should_open_picker {
            let initial_search_query = match &props.session_launch {
                commands::resume::CliSessionLaunch::OpenPicker {
                    initial_search_query,
                } => initial_search_query.clone(),
                commands::resume::CliSessionLaunch::Resume { value } => Some(value.clone()),
                _ => None,
            };
            let cached_worktree_paths = { resume_worktree_paths.read().clone() };
            let worktree_paths = cached_worktree_paths.unwrap_or_else(|| {
                let cwd = crate::bootstrap::state::get_original_cwd();
                let paths = crate::utils::get_worktree_paths::get_worktree_paths(
                    &cwd.display().to_string(),
                );
                resume_worktree_paths.set(Some(paths.clone()));
                paths
            });
            crate::dialog_launchers::launch_resume_chooser(
                props.app_store.clone(),
                worktree_paths,
                initial_search_query,
                props.resume_filter_by_pr.clone(),
                launch_repl_props.clone(),
            )
        } else {
            match &props.session_launch {
                commands::resume::CliSessionLaunch::None => {
                    // CC `main.tsx:5134`, just before the fresh session's
                    // `launchRepl`.
                    if !brief_activated.get() {
                        brief_activated.set(true);
                        maybe_activate_brief(props.brief);
                    }
                    let mut repl_props = launch_repl_props.clone();
                    repl_props.pending_hook_messages = session_start_hooks.read().clone().flatten();
                    launch_repl(props.app_store.clone(), repl_props)
                }
                commands::resume::CliSessionLaunch::Continue
                | commands::resume::CliSessionLaunch::Resume { .. } => {
                    if let Some(mut repl_props) = resumed_repl_props.read().clone() {
                        // CC `main.tsx:4279` (`--continue`) and `:5092`
                        // (`--resume <id>`): once the conversation has loaded.
                        // The picker's launch does not call it.
                        if !brief_activated.get() {
                            brief_activated.set(true);
                            maybe_activate_brief(props.brief);
                        }
                        repl_props.commands = commands.clone();
                        repl_props.initial_tools = initial_tools.clone();
                        // CC main.tsx → launchRepl retains the same dynamic MCP
                        // launch props on resume as on a fresh session.
                        repl_props.mcp_startup = Some(props.mcp_startup.clone());
                        launch_repl(props.app_store.clone(), repl_props)
                    } else if let Some(error) = resume_error.read().clone() {
                        // Maps to CC `exitWithError(root, message)`: paint the
                        // fatal message in this frame, unmount, then
                        // `process.exit(1)` after the render loop.
                        exit_with_error(&mut hooks.use_context_mut::<SystemContext>(), error)
                    } else {
                        if !resume_started.get() {
                            resume_started.set(true);
                            let launch = props.session_launch.clone();
                            let initial_agent =
                                props.repl_props.main_thread_agent_definition.clone();
                            let agent_definitions = props.app_store.get().agent_definitions.clone();
                            let restore_tx = restore_tx.clone();
                            std::thread::spawn(move || {
                                let restored = restore_cli_session_launch(
                                    launch,
                                    initial_agent,
                                    agent_definitions,
                                );
                                let _ = restore_tx.send_blocking(restored);
                            });
                        }
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Spinner
                                Text(
                                    content: " Resuming conversation…".to_string(),
                                    wrap: TextWrap::NoWrap,
                                )
                            }
                        }
                        .into_any()
                    }
                }
                commands::resume::CliSessionLaunch::OpenPicker { .. } => {
                    unreachable!("picker launch handled above")
                }
            }
        }
    };

    // Contract B clause 2: no root-level raw `AppStore` context. The store
    // reaches the tree only through `components::app::App` →
    // `state::app_state::AppStateProvider`, which is its sole provider.
    // The startup settings snapshot likewise travels as a typed prop
    // (`SetupScreensHostProps`), so no ambient
    // `Arc<SettingsWithErrors>` context is published either. No keybinding
    // runtime either: as in CC, each phase that takes keys mounts its own
    // `KeybindingSetup` — REPL (REPL.tsx:5851, :6083), each setup dialog
    // (interactiveHelpers.tsx:121-131) and the resume chooser
    // (dialogLaunchers.tsx:171-196). The theme is CC's `ink.ts` wrap: every
    // render sits under a ThemeProvider reading the configured setting.
    element! {
        crate::components::design_system::theme_provider::ThemeProvider {
            ContextProvider(value: Context::owned(clipboard.clone())) {
                // Node process.exitCode representation: reuse the existing
                // process-owned status consumed after the render loop.
                ContextProvider(value: Context::owned(props.exit_code.clone())) {
                    #(phase)
                }
            }
        }
    }
}

/// Maps to: CC `main.tsx:1106-1111` — the raw-argv scan that decides the
/// session's interactivity before Commander has parsed anything.
///
/// ```text
/// const cliArgs = process.argv.slice(2)
/// const hasPrintFlag = cliArgs.includes('-p') || cliArgs.includes('--print')
/// const hasInitOnlyFlag = cliArgs.includes('--init-only')
/// const hasSdkUrl = cliArgs.some(arg => arg.startsWith('--sdk-url'))
/// const isNonInteractive =
///   hasPrintFlag || hasInitOnlyFlag || hasSdkUrl || !process.stdout.isTTY
/// ```
///
/// Raw argv on purpose, on both sides: the value is needed before the parser
/// runs (CC's comment at `:1104` — "set isInteractiveSession before init()
/// [because] telemetry initialization calls auth functions that need this
/// flag"). So `--sdk-url` needs no `CliConfig` field to be honoured here, and
/// `-p` counts wherever it appears — CC's `includes` does not know which
/// argument is an option and which is a value either.
///
/// `stdout_is_tty` is a parameter rather than a read of the real handle so a
/// test can drive this exact function; same shape as
/// `utils/terminal_notification.rs#terminal_progress_environment_snapshot_from_env`.
pub fn compute_is_non_interactive(cli_args: &[String], stdout_is_tty: bool) -> bool {
    let has_print_flag = cli_args.iter().any(|arg| arg == "-p" || arg == "--print");
    let has_init_only_flag = cli_args.iter().any(|arg| arg == "--init-only");
    let has_sdk_url = cli_args.iter().any(|arg| arg.starts_with("--sdk-url"));
    has_print_flag || has_init_only_flag || has_sdk_url || !stdout_is_tty
}

/// Maps to: CC `main.tsx:1113-1120` — the effect half of the same block.
///
/// CC's `stopCapturingEarlyInput()` (`:1114-1116`) has no counterpart: the port
/// has no `utils/earlyInput.ts` (no `seedEarlyInput`/capture buffer exists to
/// stop), so only the `setIsInteractive` line ports. `initializeEntrypoint`
/// (`:1122-1123`) follows it in [`initialize_is_interactive`].
pub(crate) fn apply_is_interactive(cli_args: &[String], stdout_is_tty: bool) {
    let is_non_interactive = compute_is_non_interactive(cli_args, stdout_is_tty);
    let is_interactive = !is_non_interactive;
    crate::bootstrap::state::set_is_interactive(is_interactive);
}

/// Production entry for [`apply_is_interactive`] and the
/// `initializeEntrypoint(isNonInteractive)` call after it (`main.tsx:1122-1123`),
/// supplying the real stdout handle for CC's `!process.stdout.isTTY` leg.
///
/// Called from `entrypoints/cli.rs#run` before [`crate::cli::parse_cli_config`]:
/// `cli/dispatch.rs#dispatch` routes `--print` into `cli/print.rs` and never
/// reaches [`run`], so anything downstream of the parser is too late for the
/// headless session this flag exists to describe.
pub fn initialize_is_interactive(cli_args: &[String]) {
    use std::io::IsTerminal;
    let stdout_is_tty = std::io::stdout().is_terminal();
    apply_is_interactive(cli_args, stdout_is_tty);
    // Initialize entrypoint based on mode - needs to be set before any event is logged
    initialize_entrypoint(
        cli_args,
        compute_is_non_interactive(cli_args, stdout_is_tty),
    );
}

/// Maps to: CC `main.tsx:804-829` `initializeEntrypoint(isNonInteractive)`.
/// `cli_args` is the same `process.argv.slice(2)` as above. The value reaches
/// child processes through the carrier, as `process.env` does.
fn initialize_entrypoint(cli_args: &[String], is_non_interactive: bool) {
    use crate::utils::process_env::JsTruthy;
    // Skip if already set (e.g., by SDK or other entrypoints)
    if crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT")
        .truthy()
        .is_some()
    {
        return;
    }

    // Check for MCP serve command (handle flags before mcp serve, e.g., --debug mcp serve)
    let mcp_index = cli_args.iter().position(|arg| arg == "mcp");
    if mcp_index.is_some_and(|index| cli_args.get(index + 1).is_some_and(|arg| arg == "serve")) {
        crate::utils::process_env::set("CLAUDE_CODE_ENTRYPOINT", "mcp");
        return;
    }

    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_ACTION").as_deref(),
    ) {
        crate::utils::process_env::set("CLAUDE_CODE_ENTRYPOINT", "claude-code-github-action");
        return;
    }

    // Set based on interactive status
    crate::utils::process_env::set(
        "CLAUDE_CODE_ENTRYPOINT",
        if is_non_interactive { "sdk-cli" } else { "cli" },
    );
}

/// Maps to: CC `main.tsx:2755-2785` — the print action's `tools` value, i.e.
/// the `tools` argument `cli/print.ts#ask` receives and feeds `buildAllTools`
/// as `initialTools` (`print.ts:1481`).
///
/// ```text
/// let tools = getTools(toolPermissionContext)                        // :2755
/// if (feature('COORDINATOR_MODE') && isEnvTruthy(CLAUDE_CODE_COORDINATOR_MODE))
///   tools = applyCoordinatorToolFilter(tools)                        // :2757-2767
/// if (isSyntheticOutputToolEnabled({ isNonInteractiveSession }) && options.jsonSchema)
///   tools = [...tools, createSyntheticOutputTool(jsonSchema).tool]   // :2771-2785
/// ```
///
/// CC has no named function here either; the block is inline in the action.
/// `argv_json_schema` is the parsed `--json-schema` value (`:2776`). The
/// coordinator gate is `is_coordinator_mode()`, which folds the
/// build-audience feature check in. An invalid schema yields no tool and no
/// error (`:2796-2801`, telemetry-only branch), so `create_synthetic_output_tool`
/// failures are swallowed here as in CC.
pub(crate) fn build_headless_tools(
    permission_context: &crate::tool::ToolPermissionContext,
    argv_json_schema: Option<&serde_json::Value>,
) -> Vec<crate::types::tools::Tool> {
    let mut tools = crate::tools::get_tools(permission_context);
    if crate::coordinator::coordinator_mode::is_coordinator_mode() {
        tools = crate::utils::tool_pool::apply_coordinator_tool_filter(tools);
    }
    // `:619` `const isNonInteractiveSession = getIsNonInteractiveSession()`.
    let is_non_interactive_session = crate::bootstrap::state::get_is_non_interactive_session();
    let json_schema = argv_json_schema.filter(|_| {
        crate::tools::synthetic_output_tool::is_synthetic_output_tool_enabled(
            is_non_interactive_session,
        )
    });
    if let Some(schema) = json_schema {
        // `:2780-2785` — `'tool' in syntheticOutputResult` is the Ok arm.
        if let Ok(tool) =
            crate::tools::synthetic_output_tool::create_synthetic_output_tool(schema.clone())
        {
            tools.push(tool);
        }
    }
    tools
}

/// Maps to: CC `main.tsx#main` interactive path after cli.tsx dispatches here.
///
/// Mount shape: resolve launch inputs → `show_setup_screens` →
/// `repl_launcher::launch_repl` / `dialog_launchers::launch_resume_chooser`.
/// Maps to: CC `main.tsx:2023-2058`, the `--session-id` checks both modes run
/// before `setup()`, in CC's order: the flag conflict, `validateUuid`, then
/// `sessionIdExists`. `if (sessionId)` skips the block for an empty value.
/// The `--sdk-url` exemption from the last two is not ported (no `--sdk-url`).
pub(crate) fn validate_session_id_option(config: &crate::cli::CliConfig) -> Result<(), String> {
    let Some(session_id) = config.session_id.as_deref().filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    if (config.continue_session || config.resume.is_some()) && !config.fork_session {
        return Err(
            "--session-id can only be used with --continue or --resume if --fork-session is also specified."
                .to_string(),
        );
    }
    if !utils::session_storage::validate_uuid(session_id) {
        return Err("Invalid session ID. Must be a valid UUID.".to_string());
    }
    if utils::session_storage::session_id_exists(session_id) {
        return Err(format!("Session ID {session_id} is already in use."));
    }
    Ok(())
}

/// Maps to: CC `resetCursor()` (`main.tsx:6555-6562`): show the cursor on
/// stderr when it is a TTY, else on stdout when that is.
pub(crate) fn reset_cursor() {
    use std::io::{IsTerminal, Write};
    let show = utils::graceful_shutdown::SHOW_CURSOR.as_bytes();
    let _ = if std::io::stderr().is_terminal() {
        let mut stderr = std::io::stderr().lock();
        stderr.write_all(show).and_then(|()| stderr.flush())
    } else if std::io::stdout().is_terminal() {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(show).and_then(|()| stdout.flush())
    } else {
        Ok(())
    };
}

/// Maps to CC `entrypoints/init.ts:108-110`: populate the OAuth account info
/// if it is not already cached in config (a login through the VS Code
/// extension may not have). CC's `void` reaches its first request after
/// init's synchronous rest; each entrypoint starts it once its process
/// runtime exists, in the stores of that point (none yet, PORTING.md A5).
pub(crate) fn start_oauth_account_info_populate(runtime: &tokio::runtime::Handle) {
    runtime.spawn(
        crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async {
            use crate::services::oauth::client::populate_oauth_account_info_if_needed;
            if let Err(error) = populate_oauth_account_info_if_needed().await {
                crate::utils::debug::log_for_debugging(&format!(
                    "populateOAuthAccountInfoIfNeeded failed: {error}"
                ));
            }
        }),
    );
}

/// Maps to: CC `main.tsx:6524-6553` `maybeActivateBrief`. `--brief` and
/// `CLAUDE_CODE_BRIEF` are explicit opt-ins, honored when the session is
/// entitled; the env var also grants the entitlement. `options.brief` is the
/// one option it reads, so the flag is what is passed. CC calls it before
/// setup (`:3162`, ahead of the headless branch — `cli/print.rs#run` here)
/// and again on each interactive launch after it (`:4279`, `:5092`,
/// `:5134`), where a `CLAUDE_CODE_BRIEF` from settings applied after the
/// trust dialog is first visible.
pub(crate) fn maybe_activate_brief(brief_flag: bool) {
    if !(utils::feature_flags::feature_enabled(utils::feature_flags::FeatureFlag::Kairos)
        || utils::feature_flags::feature_enabled(utils::feature_flags::FeatureFlag::KairosBrief))
    {
        return;
    }
    let brief_env =
        utils::env_utils::is_env_truthy(utils::process_env::var("CLAUDE_CODE_BRIEF").as_deref());
    if !brief_flag && !brief_env {
        return;
    }
    let entitled = crate::tools::brief_tool::is_brief_entitled();
    if entitled {
        bootstrap::state::set_user_msg_opt_in(true);
    }
    crate::services::analytics::log_event(
        "tengu_brief_mode_enabled",
        serde_json::json!({
            "enabled": entitled,
            "gated": !entitled,
            "source": if brief_env { "env" } else { "flag" },
        }),
    );
}

pub fn run(config: crate::cli::CliConfig) -> ! {
    let argv = config.argv.clone();
    utils::tls_provider::install_crypto_provider();

    // `--mcp-debug` is declared but read by nothing in CC (`main.tsx:1409-1413`,
    // deprecated for `--debug`), so it does not turn debug mode on.
    utils::debug::init_from_parts(
        config.debug,
        config.debug_to_stderr,
        config.debug_file.clone(),
        config.debug_filter.as_deref(),
    );
    utils::debug::announce_debug_startup_if_enabled();
    // CC `main.tsx:883-886`.
    utils::process_signals::on_exit(reset_cursor);
    // CC `main.tsx:887-895`: SIGINT outside print mode is `process.exit(0)`:
    // the terminal resets Ink's exit hook writes, then the `'exit'`
    // listeners, with no cleanup registry. Registered before `init()`'s
    // graceful-shutdown listener, so that one never runs for SIGINT here.
    utils::process_signals::on(utils::process_signals::Signal::Int, || {
        if std::env::args().any(|arg| arg == "-p" || arg == "--print") {
            return;
        }
        use std::io::IsTerminal;
        if std::io::stdout().is_terminal() {
            let _ = utils::graceful_shutdown::reset_terminal_modes();
        }
        utils::graceful_shutdown::force_exit(0);
    });
    // Maps to CC `main.tsx:1-25`: launch both macOS keychain reads before
    // the remaining startup work so they run in parallel, then join before
    // settings/auth initialization below. This must never run from TUI update.
    utils::secure_storage::keychain_prefetch::start_keychain_prefetch();
    if let Err(error) = apply_live_startup_flags(&argv) {
        eprintln!("{error}");
        utils::cleanup_registry::exit_process(1);
    }
    // Maps to CC `main.tsx:1248-1258` preAction barrier. Any wait happens
    // before the render root exists; subsequent auth reads are memory hits.
    utils::secure_storage::keychain_prefetch::ensure_keychain_prefetch_completed();
    utils::managed_env::apply_safe_config_environment_variables();
    // Maps to CC `entrypoints/init.ts:79`, before any TLS connection, then
    // `:136-150`: load the mTLS configuration and the proxy agents.
    utils::ca_certs_config::apply_extra_ca_certs_from_config();
    // Maps to CC `entrypoints/init.ts:86-87`: "Make sure things get flushed
    // on exit".
    utils::graceful_shutdown::setup_graceful_shutdown();
    // Node writes every `process.env` assignment to the real environment; the
    // carrier does it this once, before the runtime and the background workers.
    utils::process_env::publish_startup_environment();
    utils::mtls::configure_global_mtls();
    utils::proxy::configure_global_agents();
    // Maps to CC `entrypoints/init.ts:186`: set up git-bash if relevant. The
    // `SHELL` write lands in the carrier after the startup publication above,
    // which every spawn applies.
    utils::windows_paths::set_shell_if_windows();
    utils::swarm::team_helpers::register_session_teams_cleanup();
    // CC `tools.ts:150-155` requires PowerShellTool lazily, at the first
    // `getTools()` (`main.tsx:2755`): after `init()` applied the safe settings
    // env and before the full apply. Its module-level
    // `isBackgroundTasksDisabled` is evaluated at that point.
    std::sync::LazyLock::force(&crate::tools::powershell_tool::IS_BACKGROUND_TASKS_DISABLED);
    // Maps to CC main.tsx:1273-1274 preAction; setup.ts:371 uses the same
    // idempotent sink entry. Run before subcommands and MCP startup producers.
    if let Err(error) = utils::sinks::init_sinks() {
        eprintln!("{error}");
        utils::cleanup_registry::exit_process(1);
    }
    // Maps to CC main.tsx's fire-and-forget orphaned-plugin exclusion warm.
    // Bare mode skips plugin initialization entirely. DEVIATION(SCOPE): plugin
    // orphan GC belongs to the later Plugin batch; non-bare startup warms the
    // current disk state and retains Glob's lazy fallback.
    let is_bare = config.bare || utils::env_utils::is_bare_mode();
    if !is_bare {
        utils::plugins::orphaned_plugin_filter::warm_plugin_cache_exclusions_in_background();
    }
    if let Err(error) = configure_teammate_from_cli(&argv) {
        eprintln!("{error}");
        utils::cleanup_registry::exit_process(1);
    }
    if let Err(error) = validate_session_id_option(&config) {
        eprintln!(
            "{}",
            chalk::Chalk::new().red().apply(&format!("Error: {error}"))
        );
        utils::cleanup_registry::exit_process(1);
    }
    // CC `main.tsx:3162`, before any `isBriefEnabled()` read; the interactive
    // launches call it again after setup (`Main`).
    maybe_activate_brief(config.brief);
    // CC `main.tsx:3163-3185`, right after: a persisted `defaultView: 'chat'`
    // opts an interactive session in when entitled. CC's `--tools` opt-in
    // (`:2574`) runs before both; here it runs with the permission context
    // (`build_initial_app_state_with_thinking`), and each only sets the
    // opt-in, so the result is the same.
    if (utils::feature_flags::feature_enabled(utils::feature_flags::FeatureFlag::Kairos)
        || utils::feature_flags::feature_enabled(utils::feature_flags::FeatureFlag::KairosBrief))
        && !bootstrap::state::get_is_non_interactive_session()
        && !bootstrap::state::get_user_msg_opt_in()
        && utils::settings::get_initial_settings()
            .default_view
            .as_deref()
            == Some("chat")
        && crate::tools::brief_tool::is_brief_entitled()
    {
        bootstrap::state::set_user_msg_opt_in(true);
    }

    let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
    // This is the port's stand-in for Node's single process event loop: the
    // one runtime that lives as long as the process. CC's `void promise(...)`
    // detached work (background agents) rides that loop and outlives whichever
    // turn started it; here it must ride THIS runtime, because
    // `query.rs#spawn_query` builds and drops a private per-turn runtime.
    utils::process_runtime::set_process_runtime_handle(rt.handle().clone());
    start_oauth_account_info_populate(rt.handle());
    if let Some(exit_code) = commands::mcp::xaa_idp_command::maybe_run_mcp_xaa_cli(&argv, &rt) {
        utils::cleanup_registry::exit_process(exit_code);
    }

    // Maps to: CC `main.tsx:2818-2825`: built-in plugins and bundled skills
    // register before `setup()` and the first `getCommands()`, which
    // memoizes the command table per cwd — except under the `local-agent`
    // entrypoint, which an outside launcher sets.
    if crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT").as_deref() != Some("local-agent") {
        plugins::bundled::init_builtin_plugins();
        crate::skills::bundled::init_bundled_skills();
    }

    // Maps to: CC main.tsx `[STARTUP] Running setup()...`
    let setup_started = std::time::Instant::now();
    utils::debug::log_for_debugging("[STARTUP] Running setup()...");

    // Maps to: CC setup.ts:82-84 with `main.tsx:2833`'s
    // `sessionId ? validateUuid(sessionId) : undefined`: a custom session ID
    // replaces the generated one before anything is recorded.
    if let Some(session_id) = config
        .session_id
        .as_deref()
        .filter(|id| utils::session_storage::validate_uuid(id))
    {
        bootstrap::state::switch_session(session_id.to_string(), None);
    }

    // Maps to: CC setup.ts:115-158, interactive-only interrupted Terminal.app
    // recovery before setup continues. This is the existing setup integration
    // boundary; backup policy remains in utils/appleTerminalBackup's owner.
    if !bootstrap::state::get_is_non_interactive_session() {
        use utils::apple_terminal_backup::RestoreResult;
        match rt.block_on(utils::apple_terminal_backup::check_and_restore_terminal_backup()) {
            Ok(RestoreResult::Restored) => println!("{}", chalk::Chalk::new().yellow().apply(
                "Detected an interrupted Terminal.app setup. Your original settings have been restored. You may need to restart Terminal.app for the changes to take effect.")),
            Ok(RestoreResult::Failed { backup_path }) => eprintln!("{}", chalk::Chalk::new().red().apply(&format!(
                "Failed to restore Terminal.app settings. Please manually restore your original settings with: defaults import com.apple.Terminal {backup_path}."))),
            Ok(RestoreResult::NoBackup) => {},
            Err(error) => utils::log::log_error(utils::log::LogError::new(error.to_string())),
        }
    }

    let startup_settings = Arc::new(get_settings_with_errors());
    let (mcp_startup, mcp_warnings) = match resolve_mcp_startup_config(&config) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("{error}");
            utils::cleanup_registry::exit_process(1);
        }
    };
    for warning in mcp_warnings {
        eprintln!("{warning}");
    }
    // Maps to: CC `main.tsx:2334-2340`. The explicit `--chrome` /
    // `--no-chrome` is stored for teammates to inherit, and Claude in Chrome
    // is enabled for a claude.ai subscriber (anyone in an internal build).
    // `autoEnableClaudeInChrome` (`:2341-2342`, whose cached extension check
    // records `cachedChromeExtensionInstalled`) and what CC then sets up
    // (`:2344-2389`: the MCP server, tools and prompt, its events) are not
    // ported.
    bootstrap::state::set_chrome_flag_override(config.chrome);
    let enable_claude_in_chrome = should_enable_claude_in_chrome(config.chrome)
        && (has_internal_capability(InternalCapability::Authentication)
            || is_claude_ai_subscriber());
    let mcp_startup = Arc::new(mcp_startup);
    // Maps to CC `Project.shouldSkipPersistence()` cleanupPeriodDays=0 gate.
    bootstrap::state::set_session_persistence_disabled(
        config.session_persistence == Some(false)
            || startup_settings.settings.cleanup_period_days == Some(0),
    );
    let workspace_trusted = check_has_trust_dialog_accepted();

    let (system_prompt, append_system_prompt) =
        match utils::system_prompt::resolve_cli_system_prompts(
            config.system_prompt.as_deref(),
            config.system_prompt_file.as_deref(),
            config.append_system_prompt.as_deref(),
            config.append_system_prompt_file.as_deref(),
        ) {
            Ok((custom, append)) => (custom.map(Arc::<str>::from), append.map(Arc::<str>::from)),
            Err(error) => {
                eprintln!("{error}");
                utils::cleanup_registry::exit_process(1);
            }
        };

    let mut session_launch = commands::resume::resolve_cli_session_launch(
        config.continue_session,
        config.resume.as_deref(),
    );
    let resume_filter_by_pr = config
        .from_pr
        .as_deref()
        .map(crate::screens::resume_conversation::ResumeFilterByPr::from_cli_value);
    if resume_filter_by_pr.is_some()
        && matches!(&session_launch, commands::resume::CliSessionLaunch::None)
    {
        session_launch = commands::resume::CliSessionLaunch::OpenPicker {
            initial_search_query: None,
        };
    }

    // Maps to: CC main.tsx:3230-3233; recording starts before Ink mounts.
    {
        let _runtime = rt.enter();
        if let Err(error) = utils::asciicast::install_asciicast_recorder() {
            eprintln!("{error}");
            utils::cleanup_registry::exit_process(1);
        }
    }
    // Maps to CC `loadKeybindingsSyncWithWarnings()` (loadUserBindings.ts,
    // cached): the first load, done here so it fills the loader cache before
    // anything mounts. Every `KeybindingSetup` then reads that cache, so no
    // config read enters a retained frame.
    let _ = crate::keybindings::load_user_bindings::load_keybindings_sync_with_warnings();

    let launch = match build_interactive_launch_with_system_prompts(
        &startup_settings.settings,
        &startup_settings.errors,
        workspace_trusted,
        &config,
        system_prompt,
        append_system_prompt,
    ) {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("{error}");
            utils::cleanup_registry::exit_process(1);
        }
    };
    // Maps to: CC `AppState.tsx:73-78` — `onChangeAppState` is installed by the
    // provider at mount, so every launch-phase write below stays silent
    // (Contract B clause 4). `AppStateProvider` calls `bind_on_change` when it
    // adopts this store.
    //
    // Pre-mount writer classification (Contract B clause 4, settled P5 G6).
    // All of the writers below run BEFORE adoption, so all of them are silent:
    // no `on_change`, and no listeners exist yet (the provider registers the
    // version counter at mount). Their state is therefore already in the root
    // the provider adopts — CC reaches the same first paint by running the
    // equivalent mount effects before its first commit.
    //
    //   * MCP pending clients and channel permission callbacks — no longer
    //     written here: `use_manage_mcp_connections` writes them from its
    //     mount effects, as CC's (`useManageMCPConnections.ts:179-200`,
    //     `:772-854`), after adoption.
    //   * `claude_ai_limits::bind_app_store` — permanently exempt (approved
    //     L1 `Compile-time distribution capability projection`).
    //   * keybinding warnings — no longer written here: REPL's
    //     `KeybindingSetup` mounts inside the provider and runs
    //     `useKeybindingWarnings` itself (KeybindingProviderSetup.tsx:68-121).
    //   * settings watch — DELETED at G5; ownership moved to the provider
    //     subscription (`AppState.tsx:104-110`) with the detector as the
    //     process-wide notifier (`main.tsx:689`).
    //   * startup effects (MCP connect / LSP notification / statusline) — no
    //     longer spawned here: they are mounted effects at the source and run
    //     from their mounts since P5 G10 (see `start_settings_change_detector`).
    //   * resume restore, synchronous path — applied to
    //     `launch.initial_state` before this construction (CC merges into
    //     `initialState` the same way, `sessionRestore.ts:534-550`), so it is
    //     not a store write at all.
    //   * resume restore, async path (`Main`'s restore `use_future`) — a real
    //     store write that lands after `Main` mounts, i.e. notified once the
    //     provider has adopted. CC has no counterpart write (it resolves
    //     resume before mounting), so this stays a documented seam until the
    //     pre-provider adoption work lands.
    let store = AppStore::new(launch.initial_state, None);
    let repl_props = launch.repl_props;
    let resolved_initial_model = launch.resolved_initial_model;
    initialize_lsp_if_trusted(workspace_trusted);
    // L1 equivalent of `useClaudeAiLimits()` + the warning notification hook:
    // one launch-owned listener projects the service snapshot into AppState and
    // is dropped after the retained tree unmounts.
    let _claude_ai_limits_subscription =
        crate::services::claude_ai_limits::bind_app_store(store.clone());
    // Maps to CC `initializeKeybindingWatcher()` (loadUserBindings.ts:353-404),
    // which CC starts from the first KeybindingSetup mount and keeps for the
    // process. The watcher and all reload I/O live outside the retained tree;
    // each `KeybindingSetup` mount subscribes to what it emits.
    let _keybinding_watcher =
        crate::keybindings::load_user_bindings::initialize_keybinding_watcher();

    // Maps to: CC `setup.ts:383-393`: Logo v2's recent activity is read only
    // outside bare mode and when there are release notes to show; the logo
    // renders what this cached (`getRecentActivitySync`). The release notes
    // come from the cached changelog, as the logo's own check reads them.
    if !is_bare {
        let changelog_content = utils::release_notes::read_cached_changelog_readonly();
        let release_status = utils::release_notes::check_for_release_notes_sync_readonly(
            crate::constants::product::VERSION,
            utils::config::load_global_config()
                .last_release_notes_seen
                .as_deref(),
            &changelog_content,
        );
        if release_status.has_release_notes {
            utils::logo_v2_utils::get_recent_activity();
        }
    }

    utils::debug::log_for_debugging(&format!(
        "[STARTUP] setup() completed in {}ms",
        setup_started.elapsed().as_millis()
    ));

    // Maps to CC `main.tsx:2837`, `:2949-2961`: the commands are loaded
    // before `showSetupScreens`, for TrustDialog (`:3250-3254`) and the REPL.
    let commands = Arc::new(crate::commands::get_commands(&crate::utils::cwd::get_cwd()));

    let exit_code = Arc::new(AtomicI32::new(0));
    let mount = || {
        element! {
            Main(
                app_store: store.clone(),
                startup_settings: startup_settings.clone(),
                claude_in_chrome: enable_claude_in_chrome,
                commands: commands.clone(),
                repl_props: repl_props.clone(),
                resolved_initial_model: Some(resolved_initial_model.clone()),
                session_launch: session_launch.clone(),
                resume_filter_by_pr: resume_filter_by_pr.clone(),
                mcp_startup: mcp_startup.clone(),
                brief: config.brief,
                exit_code: exit_code.clone(),
            )
        }
        .into_any()
    };

    if utils::debug::frame_profile_enabled() || utils::debug::frame_timing_log_path().is_some() {
        let stats = Arc::new(Mutex::new(RenderFrameProfileStats::default()));
        let stats_for_callback = Arc::clone(&stats);
        let profile_to_stderr = utils::debug::frame_profile_enabled();
        // Maps to: CC `interactiveHelpers.tsx:427-450` — bench-only JSONL,
        // same record shape (CC field names; sync append so no frames are
        // dropped on abrupt exit) so one analysis script consumes both
        // sides. Fields CC has and iocraft does not (optimize, patches,
        // yogaVisited/CacheHits/Live) are omitted rather than faked;
        // canvasHeight/changedCells/layoutMeasures are the Rust extras.
        let mut timing_log = utils::debug::frame_timing_log_path().and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        let render_result = rt.block_on(async {
            // CC `createRoot(getBaseRenderOptions(false))` (main.tsx:6029,
            // :6149): `exitOnCtrlC: false`, so a Ctrl+C no handler takes does
            // nothing; exiting is the double press in useTextInput and
            // useExitOnCtrlCD.
            let result = mount()
                .render_loop()
                .ignore_ctrl_c()
                .stdout(utils::asciicast::RecordingStdout(std::io::stdout()))
                .on_frame_profile(move |event| {
                    if profile_to_stderr {
                        eprintln!(
                            "cometix-frame duration={:?} update={:?} layout={:?} draw={:?} repaint_check={:?} write={:?} canvas={}x{} changed_cells={} diff_rows={} measures={} repaint={:?}",
                            event.duration,
                            event.phases.update,
                            event.phases.layout,
                            event.phases.draw,
                            event.phases.repaint_check,
                            event.phases.terminal_write,
                            event.phases.canvas_width,
                            event.phases.canvas_height,
                            event.phases.changed_cells,
                            event.phases.diff_rows_scanned,
                            event.phases.layout_measures,
                            event.repaint.as_ref().map(|repaint| repaint.reason),
                        );
                    }
                    if let Some(file) = timing_log.as_mut() {
                        use std::io::Write as _;
                        let millis = |duration: std::time::Duration| duration.as_secs_f64() * 1e3;
                        // CC gates the expensive rss/cpu samples behind
                        // CLAUDE_CODE_FRAME_TIMING_SAMPLE_EVERY; mirror it so
                        // long captures can trade sample density for overhead.
                        let sample = utils::debug::frame_timing_sample_tick();
                        let mut line = serde_json::json!({
                            // CC records `at: Date.now()`; frame cadence
                            // (inter-frame gaps) is read off this field.
                            "at": std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0),
                            "total": millis(event.duration),
                            "commit": millis(event.phases.update),
                            "yoga": millis(event.phases.layout),
                            "renderer": millis(event.phases.draw),
                            "diff": millis(event.phases.repaint_check),
                            "cellScan": millis(event.phases.changed_cell_scan),
                            "write": millis(event.phases.terminal_write),
                            "taffyMeasured": event.phases.layout_measures,
                            "taffyLive": event.phases.layout_nodes,
                            "eventSnapshot": millis(event.phases.event_snapshot),
                            "canvasAlloc": millis(event.phases.canvas_alloc),
                            "canvasSwap": millis(event.phases.canvas_swap),
                            "syncWrap": millis(event.phases.sync_wrap),
                            "settleRounds": event.phases.settle_rounds,
                            "diffRows": event.phases.diff_rows_scanned,
                            "canvasWidth": event.phases.canvas_width,
                            "canvasHeight": event.phases.canvas_height,
                            "changedCells": event.phases.changed_cells,
                        });
                        if sample {
                            let (cpu_user, cpu_system) =
                                utils::debug::process_cpu_usage_micros();
                            line["rss"] = serde_json::json!(
                                crate::hooks::use_memory_usage::process_rss_bytes()
                            );
                            line["cpu"] = serde_json::json!(
                                {"user": cpu_user, "system": cpu_system}
                            );
                        }
                        let _ = writeln!(file, "{line}");
                    }
                    stats_for_callback.lock().unwrap().record(&event);
                })
                .await;
            // The session costs are saved by the `'exit'` listener the REPL
            // registers when it mounts (`cost_hook.rs`); the transcript flush, the metadata
            // re-append and the session teams' cleanup run in the cleanup
            // registry (sessionStorage.ts:443-467, entrypoints/init.ts:191-200).
            result
        });
        utils::asciicast::dispose_asciicast_recorder();
        if render_result.is_err() {
            // The panic below ends the process (release builds abort) before
            // the exit after the render loop, so the cleanup registry and the
            // `'exit'` listeners run here — unless a shutdown in progress is
            // the one to exit.
            utils::graceful_shutdown::wait_if_shutting_down();
            utils::cleanup_registry::run_cleanup_functions_sync();
            utils::process_signals::emit_exit();
        }
        render_result.unwrap();

        let stats = stats.lock().unwrap();
        eprintln!(
            "cometix-frame-summary frames={} repaint_ratio={:.2} avg={:?} avg_update={:?} avg_layout={:?} avg_draw={:?} avg_write={:?} max_changed_cells={} max_diff_rows={}",
            stats.frames,
            stats.repaint_ratio(),
            stats.average_duration(),
            stats.average_update(),
            stats.average_layout(),
            stats.average_draw(),
            stats.average_terminal_write(),
            stats.max_changed_cells,
            stats.max_diff_rows_scanned,
        );
    } else {
        let render_result = rt.block_on(async {
            // `exitOnCtrlC: false`, as above.
            let result = mount()
                .render_loop()
                .ignore_ctrl_c()
                .stdout(utils::asciicast::RecordingStdout(std::io::stdout()))
                .await;
            // The session costs are saved by the `'exit'` listener the REPL
            // registers when it mounts (`cost_hook.rs`); the transcript flush, the metadata
            // re-append and the session teams' cleanup run in the cleanup
            // registry (sessionStorage.ts:443-467, entrypoints/init.ts:191-200).
            result
        });
        utils::asciicast::dispose_asciicast_recorder();
        if render_result.is_err() {
            // The panic below ends the process (release builds abort) before
            // the exit after the render loop, so the cleanup registry and the
            // `'exit'` listeners run here — unless a shutdown in progress is
            // the one to exit.
            utils::graceful_shutdown::wait_if_shutting_down();
            utils::cleanup_registry::run_cleanup_functions_sync();
            utils::process_signals::emit_exit();
        }
        render_result.unwrap();
    }
    // Maps to: CC `renderAndRun` (`interactiveHelpers.tsx:143-144`): once the
    // UI has unmounted, `await gracefulShutdown(0)`, or whichever shutdown or
    // `process.exit` the UI's exit asked for. `process.exitCode` (the
    // `exit_code` carrier) does not decide it: `gracefulShutdown(0)` resets it
    // to 0 (`gracefulShutdown.ts:429`).
    utils::graceful_shutdown::exit_after_render_loop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, PinnedProjectDir, TEST_ENV_LOCK,
    };
    use futures::{StreamExt, stream};
    use std::fs;

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("cometix".to_string())
            .chain(args.iter().map(|arg| arg.to_string()))
            .collect()
    }

    /// A global config past onboarding (a theme, onboarding completed), so
    /// setup starts after it (CC `interactiveHelpers.tsx:164-169`).
    fn onboarded_global_config() -> utils::config::GlobalConfig {
        utils::config::GlobalConfig {
            theme: Some("dark".to_string()),
            has_completed_onboarding: Some(true),
            ..utils::config::GlobalConfig::default()
        }
    }

    /// CC `main.tsx:4058-4062`: the teammate tree wins over the task list;
    /// neither saved leaves the view none.
    #[test]
    fn initial_expanded_view_follows_the_saved_views_like_official() {
        use crate::state::app_state_store::ExpandedView;
        let config = |spinner_tree: Option<bool>, expanded_todos: Option<bool>| {
            let mut config = crate::utils::config::GlobalConfig::default();
            config.show_spinner_tree = spinner_tree;
            config.show_expanded_todos = expanded_todos;
            config
        };
        assert_eq!(
            initial_expanded_view(&config(None, None)),
            ExpandedView::None
        );
        assert_eq!(
            initial_expanded_view(&config(Some(false), Some(true))),
            ExpandedView::Tasks
        );
        assert_eq!(
            initial_expanded_view(&config(Some(true), None)),
            ExpandedView::Teammates
        );
        assert_eq!(
            initial_expanded_view(&config(Some(true), Some(true))),
            ExpandedView::Teammates
        );
    }

    /// CC `main.tsx:3691-3699`: prompt commands that do not opt out and local
    /// commands that opt in; no local-jsx; none under
    /// `--disable-slash-commands`.
    #[test]
    fn headless_mode_keeps_the_commands_official_headless_mode_keeps() {
        let declared = crate::commands::declared_commands_for_tests();
        let kept = headless_commands(&declared, false);
        let has = |name: &str| kept.iter().any(|command| command.name == name);
        assert!(has("init"), "a prompt command");
        assert!(!has("statusline"), "a prompt command that opts out");
        assert!(has("cost"), "a local command that opts in");
        assert!(!has("clear"), "a local command that does not");
        assert!(!has("help"), "a local-jsx command");
        assert!(headless_commands(&declared, true).is_empty());
    }

    /// CC `main.tsx:2023-2058`, both modes: the flag conflict is reported
    /// before the UUID check, the UUID check is `validateUuid`'s 8-4-4-4-12
    /// form only, and `sessionIdExists` looks under the original cwd.
    #[test]
    fn session_id_option_matches_official_order_and_checks() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-session-id-{}", uuid::Uuid::new_v4()));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let original = root.join("project");
        fs::create_dir_all(&original).unwrap();
        let _project = PinnedProjectDir::at(&original);
        let config =
            |session_id: &str, continue_session: bool, fork_session: bool| crate::cli::CliConfig {
                session_id: Some(session_id.to_string()),
                continue_session,
                fork_session,
                ..crate::cli::CliConfig::default()
            };

        assert_eq!(
            validate_session_id_option(&config("not-a-uuid", true, false)).unwrap_err(),
            "--session-id can only be used with --continue or --resume if --fork-session is also specified."
        );
        for invalid in [
            "not-a-uuid",
            "550e8400e29b41d4a716446655440000",
            "{550e8400-e29b-41d4-a716-446655440000}",
        ] {
            assert_eq!(
                validate_session_id_option(&config(invalid, false, false)).unwrap_err(),
                "Invalid session ID. Must be a valid UUID.",
                "{invalid}"
            );
        }
        assert!(validate_session_id_option(&config("", true, false)).is_ok());

        let taken = uuid::Uuid::new_v4().to_string();
        let path =
            utils::session_storage::get_session_file_path(&original.display().to_string(), &taken);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
        let taken_result = validate_session_id_option(&config(&taken, true, true));
        let free =
            validate_session_id_option(&config(&uuid::Uuid::new_v4().to_string(), false, false));
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            taken_result.unwrap_err(),
            format!("Session ID {taken} is already in use.")
        );
        assert!(free.is_ok());
    }

    /// CC `main.tsx:734-752`: a `--settings` file path goes through
    /// `safeResolvePath`, the Node-semantics realpath (no Windows `\\?\`), as
    /// given; a missing file names the path it tried.
    #[test]
    fn settings_flag_file_path_resolves_like_safe_resolve_path() {
        use crate::utils::fs_operations::FsOperations as _;
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let previous = bootstrap::state::get_flag_settings_path();
        let root = std::env::temp_dir().join(format!(
            "cometix-settings-flag-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("settings.json");
        fs::write(&file, "{}").unwrap();

        load_settings_from_flag(&file.to_string_lossy()).unwrap();
        let expected = crate::utils::fs_operations::NodeFsOperations
            .realpath_sync(&file)
            .unwrap();
        assert_eq!(bootstrap::state::get_flag_settings_path(), Some(expected));

        let missing = root.join("missing.json");
        assert_eq!(
            load_settings_from_flag(&missing.to_string_lossy()).unwrap_err(),
            format!("Error: Settings file not found: {}", missing.display())
        );

        // Inline JSON: CC `tempfile.ts:24-30` names the file after the first
        // 16 hex characters of its SHA-256 (Node:
        // `createHash('sha256').update('{"a":1}').digest('hex').slice(0, 16)`).
        load_settings_from_flag(r#"  {"a":1} "#).unwrap();
        assert_eq!(
            bootstrap::state::get_flag_settings_path(),
            Some(crate::utils::node_os::tmpdir().join("claude-settings-015abd7f5cc57a2d.json"))
        );

        bootstrap::state::set_flag_settings_path(previous);
        let _ = fs::remove_dir_all(&root);
    }

    /// Moves the process into `root` for one `Main` test and moves it back
    /// unconditionally.
    ///
    /// The cwd and `original_cwd` are process state, not test state: leaving
    /// either pointed at a deleted temp directory makes every later test that
    /// resolves a relative path or reads `projectSettings` read the wrong root.
    /// A plain restore at the end of the body only runs when the body reaches
    /// it, so a single failing assertion here used to fail the rest of the run.
    struct MainProcessStateGuard {
        previous_cwd: std::path::PathBuf,
        _project: PinnedProjectDir,
        previous_env: Vec<EnvVarGuard>,
        root: std::path::PathBuf,
    }

    impl MainProcessStateGuard {
        fn enter(root: &std::path::Path, env_keys: &[&'static str]) -> Self {
            let guard = Self {
                previous_cwd: std::env::current_dir().unwrap(),
                _project: PinnedProjectDir::at(root),
                previous_env: env_keys
                    .iter()
                    .map(|key| EnvVarGuard::preserve(key))
                    .collect(),
                root: root.to_path_buf(),
            };
            std::env::set_current_dir(root).unwrap();
            guard
        }
    }

    impl Drop for MainProcessStateGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous_cwd);
            self.previous_env.clear();
            utils::config::set_test_global_config(None);
            crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn append_hook_marker_command(path: &std::path::Path) -> String {
        #[cfg(windows)]
        {
            format!("echo start>>\"{}\"", path.display())
        }
        #[cfg(not(windows))]
        {
            let path = path.display().to_string().replace('\'', "'\\''");
            format!("printf '%s\\n' 'start' >> '{path}'")
        }
    }

    /// [`append_hook_marker_command`], then a `systemMessage` the REPL shows
    /// as `SessionStart:<source> says: <message>` (`AttachmentMessage.tsx:
    /// 421-425`). It is parsed once the hook has exited, so when it is on
    /// screen the marker is complete.
    fn append_hook_marker_and_say_command(path: &std::path::Path, message: &str) -> String {
        let say = format!(r#"{{"systemMessage":"{message}"}}"#);
        #[cfg(windows)]
        {
            format!("{} & echo {say}", append_hook_marker_command(path))
        }
        #[cfg(not(windows))]
        {
            format!("{}; printf '%s' '{say}'", append_hook_marker_command(path))
        }
    }

    #[test]
    fn live_setting_sources_flag_updates_the_allowed_source_boundary() {
        struct LiveFlagStateRestore {
            allowed_sources: Vec<String>,
            additional_dirs: Vec<std::path::PathBuf>,
            cli_agents: Option<serde_json::Value>,
            inline_plugins: Vec<std::path::PathBuf>,
            use_cowork_plugins: bool,
        }

        impl LiveFlagStateRestore {
            fn capture() -> Self {
                Self {
                    allowed_sources: bootstrap::state::get_allowed_setting_sources(),
                    additional_dirs: bootstrap::state::get_additional_directories_for_claude_md(),
                    cli_agents: bootstrap::state::get_cli_agents_json(),
                    inline_plugins: bootstrap::state::get_inline_plugins(),
                    use_cowork_plugins: bootstrap::state::get_use_cowork_plugins(),
                }
            }
        }

        impl Drop for LiveFlagStateRestore {
            fn drop(&mut self) {
                bootstrap::state::set_allowed_setting_sources(self.allowed_sources.clone());
                bootstrap::state::set_additional_directories_for_claude_md(
                    self.additional_dirs.clone(),
                );
                bootstrap::state::set_cli_agents_json(self.cli_agents.clone());
                bootstrap::state::set_inline_plugins(self.inline_plugins.clone());
                bootstrap::state::set_use_cowork_plugins(self.use_cowork_plugins);
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _restore = LiveFlagStateRestore::capture();
        apply_live_startup_flags(&argv(&["--setting-sources", "user,local"])).unwrap();
        assert_eq!(
            bootstrap::state::get_allowed_setting_sources(),
            vec!["userSettings".to_string(), "localSettings".to_string()]
        );

        let error =
            apply_live_startup_flags(&argv(&["--setting-sources", "workspace"])).unwrap_err();
        assert_eq!(
            error,
            "Invalid setting source: workspace. Valid options are: user, project, local"
        );
        assert_eq!(
            bootstrap::state::get_allowed_setting_sources(),
            vec!["userSettings".to_string(), "localSettings".to_string()]
        );
    }

    fn mcp_config_cli(server: serde_json::Value) -> crate::cli::CliConfig {
        crate::cli::CliConfig {
            mcp_config: vec![serde_json::json!({ "mcpServers": server }).to_string()],
            ..crate::cli::CliConfig::default()
        }
    }

    /// CC `main.tsx:2292-2298`: `CHICAGO_MCP` is on in the production build
    /// (SrcRef `scripts/build.ts:103`), so "computer-use" is a reserved
    /// `--mcp-config` name unless an SDK host owns it.
    #[test]
    fn computer_use_is_a_reserved_mcp_config_name() {
        let reserved = mcp_config_cli(serde_json::json!({
            "computer-use": { "command": "fake" }
        }));
        assert_eq!(
            resolve_mcp_startup_config_with_enterprise(&reserved, false).unwrap_err(),
            "Error: Invalid MCP configuration: \"computer-use\" is a reserved MCP name."
        );

        let sdk = mcp_config_cli(serde_json::json!({
            "computer-use": { "type": "sdk", "name": "host" }
        }));
        assert!(resolve_mcp_startup_config_with_enterprise(&sdk, false).is_ok());
    }

    /// Without the build feature the name is free.
    #[test]
    fn computer_use_is_free_without_its_build_feature() {
        let _chicago = FeatureOverrideGuard::set(FeatureFlag::ChicagoMcp, false);
        let config = mcp_config_cli(serde_json::json!({
            "computer-use": { "command": "fake" }
        }));
        assert!(resolve_mcp_startup_config_with_enterprise(&config, false).is_ok());
    }

    #[test]
    fn dynamic_mcp_startup_enforces_official_enterprise_conflicts_and_sdk_exemption() {
        let non_sdk_json = serde_json::json!({
            "mcpServers": { "docs": { "command": "docs-server" } }
        })
        .to_string();
        let sdk_json = serde_json::json!({
            "mcpServers": { "sdk": { "type": "sdk", "name": "host" } }
        })
        .to_string();

        let reserved = crate::cli::CliConfig {
            mcp_config: vec![
                serde_json::json!({
                    "mcpServers": { "claude-in-chrome": { "command": "fake" } }
                })
                .to_string(),
            ],
            ..crate::cli::CliConfig::default()
        };
        assert!(
            resolve_mcp_startup_config_with_enterprise(&reserved, false)
                .unwrap_err()
                .contains("reserved MCP name")
        );

        let strict = crate::cli::CliConfig {
            mcp_config: vec![non_sdk_json.clone()],
            strict_mcp_config: true,
            ..crate::cli::CliConfig::default()
        };
        assert!(
            resolve_mcp_startup_config_with_enterprise(&strict, true)
                .unwrap_err()
                .contains("--strict-mcp-config")
        );

        let dynamic = crate::cli::CliConfig {
            mcp_config: vec![non_sdk_json],
            ..crate::cli::CliConfig::default()
        };
        assert!(
            resolve_mcp_startup_config_with_enterprise(&dynamic, true)
                .unwrap_err()
                .contains("cannot dynamically configure MCP servers")
        );

        let sdk = crate::cli::CliConfig {
            mcp_config: vec![sdk_json],
            ..crate::cli::CliConfig::default()
        };
        let (resolved, warnings) = resolve_mcp_startup_config_with_enterprise(&sdk, true).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(
            resolved.dynamic["sdk"].transport,
            crate::services::mcp::types::Transport::Sdk
        );
    }

    #[test]
    fn main_completes_setup_before_direct_resume_session_start_hooks() {
        // Mirror the process runtime published by the production entrypoint.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let cwd = std::env::temp_dir().join(format!(
            "cometix-main-resume-order-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&cwd).unwrap();
        let cwd = fs::canonicalize(&cwd).unwrap();
        let _process_state = MainProcessStateGuard::enter(
            &cwd,
            &[
                "CLAUDE_CODE_SIMPLE",
                "CLAUBBIT",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "TERM",
                "TERM_PROGRAM",
                "CURSOR_TRACE_ID",
                "VSCODE_GIT_ASKPASS_MAIN",
                "__CFBundleIdentifier",
                "VisualStudioVersion",
                "TERMINAL_EMULATOR",
            ],
        );
        let _projects_guard =
            utils::session_storage::set_test_projects_dir_override(cwd.join("projects"));
        crate::utils::process_env::remove("CLAUDE_CODE_SIMPLE");
        crate::utils::process_env::set("CLAUBBIT", "1");
        // The onboarding reads its steps itself (CC `Onboarding.tsx:48`,
        // `:128-141`, `:181`): OAuth off (an external auth token), no API key
        // to approve, and a terminal not offered setup, so its steps are
        // theme and security. `env` takes the terminal once, before this
        // test's first read of it.
        crate::utils::process_env::set("ANTHROPIC_AUTH_TOKEN", "test-token");
        crate::utils::process_env::remove("ANTHROPIC_API_KEY");
        crate::utils::process_env::set("TERM", "xterm-256color");
        crate::utils::process_env::set("TERM_PROGRAM", "WezTerm");
        crate::utils::process_env::remove("CURSOR_TRACE_ID");
        crate::utils::process_env::remove("VSCODE_GIT_ASKPASS_MAIN");
        crate::utils::process_env::remove("__CFBundleIdentifier");
        crate::utils::process_env::remove("VisualStudioVersion");
        crate::utils::process_env::remove("TERMINAL_EMULATOR");
        utils::config::set_test_global_config(Some(utils::config::GlobalConfig::default()));
        utils::config::reset_trust_dialog_accepted_cache_for_testing();
        // This test is about ORDER — setup finishes before the resume
        // SessionStart hook fires — but the empty global config above leaves the
        // workspace untrusted, and CC skips ALL hooks in an untrusted
        // interactive session (`utils/hooks.ts:1994-1999`, ported into
        // `services::hooks::should_skip_hook_execution`). Without this the hook
        // never runs and the assertion below reads as an ordering bug.
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();

        let marker_path = cwd.join("resume-hook-order.txt");
        // A resumed launch runs 'resume' in the loader and no 'startup'
        // (`main.tsx:3486-3492`, gh-30825). The startup marker only catches a
        // wrong startup run that finishes before the loop below stops.
        let startup_marker = cwd.join("startup-hook-ran.txt");
        let settings = SettingsJson {
            hooks: Some(serde_json::json!({
                "SessionStart": [{
                    "matcher": "resume",
                    "hooks": [{
                        "type": "command",
                        "command": append_hook_marker_and_say_command(&marker_path, "resume hook ran"),
                        "timeout": 5
                    }]
                }, {
                    "matcher": "startup",
                    "hooks": [{
                        "type": "command",
                        "command": append_hook_marker_command(&startup_marker),
                        "timeout": 5
                    }]
                }]
            })),
            ..SettingsJson::default()
        };
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &settings, None, false,
        );
        let startup_settings = Arc::new(SettingsWithErrors {
            settings: settings.clone(),
            errors: Vec::new(),
            policy_settings: None,
        });
        let session_id = uuid::Uuid::new_v4().to_string();
        let session_file =
            utils::session_storage::get_session_file_path(&cwd.display().to_string(), &session_id);
        fs::create_dir_all(session_file.parent().unwrap()).unwrap();
        fs::write(
            &session_file,
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "user",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "parentUuid": null,
                    "sessionId": session_id,
                    "cwd": cwd.display().to_string(),
                    "timestamp": "2026-07-12T00:00:00.000Z",
                    "message": {"role": "user", "content": "resume after setup"}
                })
            ),
        )
        .unwrap();
        let make_store = || {
            AppStore::new(
                build_initial_app_state(&settings, &[], true, &crate::cli::CliConfig::default())
                    .unwrap(),
                None,
            )
        };
        let mut before_setup = element! {
            Main(
                app_store: make_store(),
                startup_settings: startup_settings.clone(),
                repl_props: ReplProps::default(),
                session_launch: commands::resume::CliSessionLaunch::Resume {
                    value: session_id.clone(),
                },
            )
        };
        let first = futures::executor::block_on(
            before_setup
                .mock_terminal_render_loop(
                    MockTerminalConfig::with_events(stream::empty()).with_size(120, 30),
                )
                .next(),
        )
        .expect("setup frame");
        assert!(first.to_string().contains("Welcome to Claude Code"));
        assert!(
            !marker_path.exists(),
            "resume hook ran before setup completed"
        );

        let mut after_setup = element! {
            Main(
                app_store: make_store(),
                startup_settings: startup_settings.clone(),
                repl_props: ReplProps::default(),
                session_launch: commands::resume::CliSessionLaunch::Resume {
                    value: session_id.clone(),
                },
            )
        };
        futures::executor::block_on(async {
            // One Enter per onboarding step (theme, then security), each sent
            // once its step is on screen: delivered inside one render pass,
            // the step the first Enter advances to never mounts a handler for
            // the second, and setup stalls on the security screen.
            let (keys, events) = async_channel::unbounded();
            let mut render_loop = Box::pin(after_setup.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 30),
            ));
            let mut frames = Vec::new();
            let mut steps = [
                "Choose the text style that looks best with your terminal",
                "Security notes:",
            ]
            .into_iter();
            let mut waiting_for = steps.next();
            let hook_says = "SessionStart:resume says: resume hook ran";
            eprintln!("waiting for {waiting_for:?}");
            loop {
                let text = render_loop
                    .next()
                    .await
                    .unwrap_or_else(|| {
                        panic!(
                            "the render loop ended; frames=\n{}",
                            frames.join("\n--- frame ---\n")
                        )
                    })
                    .to_string();
                let hook_ran = text.contains(hook_says);
                if let Some(step) = waiting_for.filter(|step| text.contains(step)) {
                    // Setup is not over until this Enter lands.
                    assert!(
                        !marker_path.exists(),
                        "the resume hook ran during setup, at {step:?}"
                    );
                    keys.try_send(TerminalEvent::Key(KeyEvent::new(
                        KeyEventKind::Press,
                        KeyCode::Enter,
                    )))
                    .unwrap();
                    waiting_for = steps.next();
                    eprintln!("waiting for {:?}", waiting_for.unwrap_or(hook_says));
                }
                frames.push(text);
                if hook_ran {
                    break;
                }
            }
            assert!(
                waiting_for.is_none(),
                "the resume hook's message came before setup finished; frames=\n{}",
                frames.join("\n--- frame ---\n")
            );
        });
        assert_eq!(fs::read_to_string(&marker_path).unwrap().trim(), "start");
        assert!(
            !startup_marker.exists(),
            "a resumed launch ran SessionStart('startup')"
        );
    }

    /// CC `main.tsx:3481-3497`: after setup a fresh session runs
    /// SessionStart('startup') with the main-thread agent's type and the
    /// launch's `resolvedInitialModel`, and the REPL shows its messages when
    /// it finishes (`:5126-5131`, `useDeferredHookMessages`). The hook's
    /// `systemMessage` is one CC renders (`AttachmentMessage.tsx:421-425`).
    #[cfg(not(windows))]
    #[test]
    fn fresh_launch_runs_the_session_start_startup_hooks_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let cwd = std::env::temp_dir().join(format!(
            "cometix-main-startup-hooks-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&cwd).unwrap();
        let cwd = fs::canonicalize(&cwd).unwrap();
        let _process_state =
            MainProcessStateGuard::enter(&cwd, &["CLAUDE_CODE_SIMPLE", "CLAUBBIT"]);
        let _projects_guard =
            utils::session_storage::set_test_projects_dir_override(cwd.join("projects"));
        crate::utils::process_env::remove("CLAUDE_CODE_SIMPLE");
        crate::utils::process_env::set("CLAUBBIT", "1");
        utils::config::set_test_global_config(Some(onboarded_global_config()));
        utils::config::reset_trust_dialog_accepted_cache_for_testing();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let marker = cwd.join("startup-hook-input.jsonl");
        let path = marker.display().to_string().replace('\'', "'\\''");
        let output = r#"{"systemMessage":"startup notice"}"#;
        let settings = SettingsJson {
            hooks: Some(serde_json::json!({
                "SessionStart": [{
                    "hooks": [{
                        "type": "command",
                        "command": format!("cat >> '{path}'; printf '%s' '{output}'"),
                    }]
                }]
            })),
            ..SettingsJson::default()
        };
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &settings, None, false,
        );
        let model = crate::utils::model::model::parse_user_specified_model("sonnet");
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "reviewer",
            "Reviews",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::ProjectSettings,
        );
        let mut app = element! {
            Main(
                app_store: AppStore::new(AppState::default(), None),
                startup_settings: Arc::new(SettingsWithErrors {
                    settings,
                    errors: Vec::new(),
                    policy_settings: None,
                }),
                repl_props: ReplProps {
                    main_thread_agent_definition: Some(Arc::new(agent)),
                    ..ReplProps::default()
                },
                resolved_initial_model: Some(model.clone()),
                session_launch: commands::resume::CliSessionLaunch::None,
            )
        };

        let frame = futures::executor::block_on(async {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(stream::empty()).with_size(120, 30),
            ));
            loop {
                let frame = render_loop.next().await.expect("the REPL keeps rendering");
                let text = frame.to_string();
                // CC renders the hook's `hook_system_message` as
                // `<hookName> says: <content>` (`AttachmentMessage.tsx:421-425`),
                // hookName `SessionStart:startup` (`hooks.ts:1987`).
                if text.contains("SessionStart:startup says: startup notice") {
                    break text;
                }
            }
        });

        let inputs = serde_json::Deserializer::from_str(&fs::read_to_string(&marker).unwrap())
            .into_iter::<serde_json::Value>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(inputs.len(), 1, "frame:\n{frame}");
        assert_eq!(
            (
                inputs[0]["source"].as_str(),
                inputs[0]["agent_type"].as_str(),
                inputs[0]["model"].as_str()
            ),
            (Some("startup"), Some("reviewer"), Some(model.as_str()))
        );
    }

    /// CC `main.tsx:3336-3338`, `:3686-3689`: a launch exits after the
    /// organization check with an invalid organization's message, or the
    /// check's error; a valid organization, or no result yet, does not.
    #[test]
    fn org_validation_failure_is_the_invalid_message_or_the_error() {
        use crate::utils::auth::OrgValidationResult;
        assert_eq!(org_validation_failure(None), None);
        assert_eq!(
            org_validation_failure(Some(&Ok(OrgValidationResult::Valid))),
            None
        );
        assert_eq!(
            org_validation_failure(Some(&Ok(OrgValidationResult::Invalid {
                message: "wrong organization".to_string(),
            }))),
            Some("wrong organization".to_string())
        );
        assert_eq!(
            org_validation_failure(Some(&Err("refresh failed".to_string()))),
            Some("refresh failed".to_string())
        );
    }

    /// CC `main.tsx:3332-3338`: after setup, an organization the policy's
    /// forceLoginOrgUUID requires but the token cannot be shown to belong to
    /// (the profile fetch closed by the OAuth gate fails closed) exits with
    /// the check's message (`exitWithError`, exit code 1) instead of
    /// starting the REPL.
    #[test]
    fn a_failed_org_check_after_setup_exits_with_its_message() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-main-org-check-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let _process_state = MainProcessStateGuard::enter(&root, &["CLAUBBIT"]);
        crate::utils::process_env::set("CLAUBBIT", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let managed = root.join("managed");
        fs::create_dir_all(&managed).unwrap();
        fs::write(
            managed.join("managed-settings.json"),
            r#"{"forceLoginOrgUUID":"org-required"}"#,
        )
        .unwrap();
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "env-token");
        let _socket = EnvVarGuard::unset("ANTHROPIC_UNIX_SOCKET");
        // Bare mode reads no tokens, which would pass the check.
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        utils::settings::settings_cache::reset_settings_cache();
        utils::config::set_test_global_config(Some(onboarded_global_config()));
        utils::config::reset_trust_dialog_accepted_cache_for_testing();
        let _projects_guard =
            utils::session_storage::set_test_projects_dir_override(root.join("projects"));
        let mut app = element! {
            Main(
                app_store: AppStore::new(AppState::default(), None),
                startup_settings: Arc::new(SettingsWithErrors::default()),
                repl_props: ReplProps::default(),
                session_launch: commands::resume::CliSessionLaunch::None,
                exit_code: Arc::new(AtomicI32::new(0)),
            )
        };
        let _ = utils::graceful_shutdown::take_render_exit();
        let frames = futures::executor::block_on(async {
            app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(stream::empty()).with_size(160, 20),
            )
            .map(|canvas| canvas.to_string())
            .collect::<Vec<_>>()
            .await
        });
        assert_eq!(
            utils::graceful_shutdown::take_render_exit(),
            utils::graceful_shutdown::RenderExit::ProcessExit(1),
            "frames=\n{}",
            frames.join("\n--- frame ---\n")
        );
        // The REPL never started: its prompt footer is in no frame.
        assert!(
            !frames.iter().any(|frame| frame.contains("? for shortcuts")),
            "frames=\n{}",
            frames.join("\n--- frame ---\n")
        );
        assert!(
            frames
                .iter()
                .any(|frame| frame.contains("Unable to verify organization")),
            "frames=\n{}",
            frames.join("\n--- frame ---\n")
        );
        utils::settings::settings_cache::reset_settings_cache();
    }

    #[test]
    fn direct_uuid_resume_failure_renders_exit_with_error_and_requests_exit_one() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-main-fatal-resume-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let _process_state = MainProcessStateGuard::enter(&root, &["CLAUBBIT"]);
        crate::utils::process_env::set("CLAUBBIT", "1");
        utils::config::set_test_global_config(Some(onboarded_global_config()));
        utils::config::reset_trust_dialog_accepted_cache_for_testing();
        let _projects_guard =
            utils::session_storage::set_test_projects_dir_override(root.join("projects"));
        let startup_settings = Arc::new(SettingsWithErrors {
            settings: SettingsJson::default(),
            errors: Vec::new(),
            policy_settings: None,
        });
        let missing_session_id = uuid::Uuid::new_v4().to_string();
        let exit_code = Arc::new(AtomicI32::new(0));
        let mut app = element! {
            Main(
                app_store: AppStore::new(AppState::default(), None),
                startup_settings: startup_settings,
                repl_props: ReplProps::default(),
                session_launch: commands::resume::CliSessionLaunch::Resume {
                    value: missing_session_id.clone(),
                },
                exit_code: exit_code.clone(),
            )
        };

        // `exitWithError` unmounts: the frames end with the loop.
        let _ = utils::graceful_shutdown::take_render_exit();
        let frames = futures::executor::block_on(async {
            app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(stream::empty()).with_size(120, 20),
            )
            .map(|canvas| canvas.to_string())
            .collect::<Vec<_>>()
            .await
        });

        // CC `exitWithMessage` → `process.exit(1)` (`interactiveHelpers.tsx:111-114`).
        assert_eq!(
            utils::graceful_shutdown::take_render_exit(),
            utils::graceful_shutdown::RenderExit::ProcessExit(1),
            "frames=\n{}",
            frames.join("\n--- frame ---\n")
        );
        assert!(
            frames.iter().any(|frame| frame.contains(&format!(
                "No conversation found with session ID: {missing_session_id}"
            ))),
            "frames=\n{}",
            frames.join("\n--- frame ---\n")
        );
    }

    #[test]
    fn non_unique_cli_resume_value_opens_filtered_picker_after_setup() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-main-resume-search-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let _process_state = MainProcessStateGuard::enter(&root, &["CLAUBBIT"]);
        crate::utils::process_env::set("CLAUBBIT", "1");
        utils::config::set_test_global_config(Some(onboarded_global_config()));
        utils::config::reset_trust_dialog_accepted_cache_for_testing();
        let _projects_guard =
            utils::session_storage::set_test_projects_dir_override(root.join("projects"));

        let session_id = uuid::Uuid::new_v4().to_string();
        let session_file =
            utils::session_storage::get_session_file_path(&root.display().to_string(), &session_id);
        fs::create_dir_all(session_file.parent().unwrap()).unwrap();
        fs::write(
            &session_file,
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "user",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "sessionId": session_id,
                    "cwd": root.display().to_string(),
                    "timestamp": "2026-07-12T00:00:00.000Z",
                    "message": {
                        "role": "user",
                        "content": "needle startup picker"
                    }
                })
            ),
        )
        .unwrap();

        let startup_settings = Arc::new(SettingsWithErrors {
            settings: SettingsJson::default(),
            errors: Vec::new(),
            policy_settings: None,
        });
        let store = AppStore::new(
            build_initial_app_state(
                &startup_settings.settings,
                &[],
                true,
                &crate::cli::CliConfig::default(),
            )
            .unwrap(),
            None,
        );
        let mut app = element! {
            Main(
                app_store: store,
                startup_settings: startup_settings,
                repl_props: ReplProps::default(),
                session_launch: commands::resume::CliSessionLaunch::Resume {
                    value: "needle startup picker".to_string(),
                },
            )
        };
        let text = futures::executor::block_on(async {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(stream::empty()).with_size(100, 30),
            ));
            let mut last = String::new();
            eprintln!("waiting for the filtered resume picker");
            while !(last.contains("Resume Session") && last.contains("needle startup picker")) {
                last = render_loop
                    .next()
                    .await
                    .unwrap_or_else(|| panic!("the render loop ended; canvas=\n{last}"))
                    .to_string();
            }
            last
        });

        assert!(text.contains("Resume Session"), "canvas=\n{text}");
        assert!(text.contains("needle startup picker"), "canvas=\n{text}");
        assert!(
            !text.contains("No conversations found to resume"),
            "non-unique search must enter the chooser, not fail startup; canvas=\n{text}"
        );
    }

    /// Restores the session identity, cwd and worktree a CLI resume moves.
    struct CliResumeRestore {
        session_id: String,
        project_dir: Option<std::path::PathBuf>,
        cwd: std::path::PathBuf,
        worktree: Option<crate::utils::worktree::WorktreeSession>,
        root: std::path::PathBuf,
    }

    impl CliResumeRestore {
        fn enter(label: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("cometix-{label}-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&root).unwrap();
            let restore = Self {
                session_id: crate::bootstrap::state::get_session_id(),
                project_dir: crate::bootstrap::state::get_session_project_dir(),
                cwd: std::env::current_dir().unwrap(),
                worktree: crate::utils::worktree::get_current_worktree_session(),
                root: fs::canonicalize(root).unwrap(),
            };
            crate::utils::worktree::restore_worktree_session(None);
            crate::services::hooks::test_support::capture_no_settings_hooks();
            restore
        }

        /// A session file of `root`'s project with one user message and `rows`.
        fn write_session(&self, rows: &[serde_json::Value]) -> String {
            let id = uuid::Uuid::new_v4().to_string();
            let path = utils::session_storage::get_session_file_path(
                &self.root.display().to_string(),
                &id,
            );
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let user = serde_json::json!({"type": "user", "uuid": uuid::Uuid::new_v4().to_string(),
                "parentUuid": null, "sessionId": id, "timestamp": "2026-11-02T00:00:00.000Z",
                "message": {"role": "user", "content": "hello"}});
            let mut text = format!("{user}\n");
            for row in rows {
                let mut row = row.clone();
                row["sessionId"] = serde_json::json!(id);
                text.push_str(&format!("{row}\n"));
            }
            fs::write(path, text).unwrap();
            id
        }
    }

    impl Drop for CliResumeRestore {
        fn drop(&mut self) {
            crate::bootstrap::state::switch_session(
                self.session_id.clone(),
                self.project_dir.clone(),
            );
            let _ = std::env::set_current_dir(&self.cwd);
            crate::utils::worktree::restore_worktree_session(self.worktree.clone());
            utils::session_storage::clear_session_metadata();
            utils::session_storage::reset_session_file_pointer();
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// CC `main.tsx:4586-4626`, `:5000-5034`: `--resume <value>` is a session
    /// ID only when `validateUuid` says so (a dashless hex string is a title);
    /// otherwise the one exact custom-title match resumes, and no match or
    /// several open the picker (`Ok(None)`).
    #[test]
    fn cli_resume_value_resolves_like_official_main() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = CliResumeRestore::enter("cli-resume-route");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", fixture.root.join("config"));
        let _project = PinnedProjectDir::at(&fixture.root);
        let titled = |title: &str| {
            fixture
                .write_session(&[serde_json::json!({"type": "custom-title", "customTitle": title})])
        };
        let unique = titled("Unique Title");
        titled("Twice");
        titled("Twice");
        let route = |value: &str| {
            restore_cli_session_launch(
                commands::resume::CliSessionLaunch::Resume {
                    value: value.to_string(),
                },
                None,
                Arc::new(Default::default()),
            )
        };
        let missing = uuid::Uuid::new_v4().to_string();

        assert_eq!(
            route(&missing).err(),
            Some(format!("No conversation found with session ID: {missing}"))
        );
        assert!(matches!(
            route("550e8400e29b41d4a716446655440000"),
            Ok(None)
        ));
        assert!(matches!(route("Twice"), Ok(None)));
        let processed = route("unique title")
            .unwrap()
            .expect("the one exact title match resumes");
        assert_eq!(
            processed.resume_restore_stores.session_id.as_deref(),
            Some(unique.as_str())
        );
        assert_eq!(
            processed.resume_restore_stores.entrypoint,
            Some(crate::types::command::ResumeEntrypoint::CliFlag)
        );
    }

    /// CC `main.tsx:5045-5052`: a `--resume` whose processing throws (here
    /// `setCwd` on a worktree path that is not absolute) exits with "Failed to
    /// resume session <id>"; `--continue` with nothing to continue exits with
    /// "No conversation found to continue".
    #[test]
    fn cli_resume_failures_use_official_messages() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = CliResumeRestore::enter("cli-resume-failure");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", fixture.root.join("config"));
        let _project = PinnedProjectDir::at(&fixture.root);
        let continued = restore_cli_session_launch(
            commands::resume::CliSessionLaunch::Continue,
            None,
            Arc::new(Default::default()),
        );
        fs::create_dir_all(fixture.root.join("rel-wt")).unwrap();
        std::env::set_current_dir(&fixture.root).unwrap();
        let id = fixture.write_session(&[serde_json::json!({"type": "worktree-state",
            "worktreeSession": {"originalCwd": fixture.root, "worktreePath": "rel-wt",
                "worktreeName": "rel-wt", "sessionId": "rel-wt"}})]);

        let resumed = restore_cli_session_launch(
            commands::resume::CliSessionLaunch::Resume { value: id.clone() },
            None,
            Arc::new(Default::default()),
        );

        assert_eq!(
            continued.err().as_deref(),
            Some("No conversation found to continue")
        );
        assert_eq!(
            resumed.err(),
            Some(format!("Failed to resume session {id}"))
        );
    }

    #[test]
    fn extract_teammate_options_matches_official_hidden_cli_shape() {
        let options = extract_teammate_options(&argv(&[
            "--agent-id",
            "reviewer@alpha",
            "--agent-name=reviewer",
            "--team-name",
            "alpha",
            "--agent-color",
            "green",
            "--plan-mode-required",
            "--parent-session-id",
            "parent-session",
            "--teammate-mode",
            "tmux",
            "--agent-type",
            "general-purpose",
        ]))
        .unwrap();

        assert_eq!(options.agent_id.as_deref(), Some("reviewer@alpha"));
        assert_eq!(options.agent_name.as_deref(), Some("reviewer"));
        assert_eq!(options.team_name.as_deref(), Some("alpha"));
        assert_eq!(options.agent_color.as_deref(), Some("green"));
        assert_eq!(options.plan_mode_required, Some(true));
        assert_eq!(options.parent_session_id.as_deref(), Some("parent-session"));
        assert_eq!(
            options.teammate_mode,
            Some(utils::swarm::backends::teammate_mode_snapshot::TeammateMode::Tmux)
        );
        assert_eq!(options.agent_type.as_deref(), Some("general-purpose"));
    }

    #[test]
    fn configure_teammate_from_cli_sets_dynamic_context_and_mode_override_like_official() {
        let _teammate_lock = utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();
        let _backend_lock = utils::swarm::backends::registry::TEST_BACKEND_REGISTRY_LOCK
            .lock()
            .unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        utils::teammate::clear_dynamic_team_context();
        utils::swarm::backends::teammate_mode_snapshot::reset_teammate_mode_snapshot_for_test();

        configure_teammate_from_cli(&argv(&[
            "--agent-id",
            "reviewer@alpha",
            "--agent-name",
            "reviewer",
            "--team-name",
            "alpha",
            "--agent-color",
            "green",
            "--plan-mode-required",
            "--parent-session-id",
            "parent-session",
            "--teammate-mode",
            "in-process",
        ]))
        .unwrap();

        assert!(utils::teammate::is_teammate());
        assert_eq!(
            utils::teammate::get_agent_name().as_deref(),
            Some("reviewer")
        );
        assert_eq!(
            utils::teammate::get_team_name(None).as_deref(),
            Some("alpha")
        );
        assert_eq!(
            utils::teammate::get_teammate_color().as_deref(),
            Some("green")
        );
        assert!(utils::teammate::is_plan_mode_required());
        assert_eq!(
            utils::teammate::get_parent_session_id().as_deref(),
            Some("parent-session")
        );
        assert_eq!(
            utils::swarm::backends::teammate_mode_snapshot::get_cli_teammate_mode_override(),
            Some(utils::swarm::backends::teammate_mode_snapshot::TeammateMode::InProcess)
        );

        utils::teammate::clear_dynamic_team_context();
        utils::swarm::backends::teammate_mode_snapshot::reset_teammate_mode_snapshot_for_test();
        crate::utils::process_env::remove("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS");
    }

    #[test]
    fn configure_teammate_from_cli_requires_identity_triplet_like_official() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let error = configure_teammate_from_cli(&argv(&[
            "--agent-id",
            "reviewer@alpha",
            "--team-name",
            "alpha",
        ]))
        .unwrap_err();

        assert!(error.contains("--agent-id, --agent-name, and --team-name"));
        crate::utils::process_env::remove("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS");
    }

    #[test]
    fn headless_initial_app_state_leaves_the_launch_override_alone() {
        // CC `main.tsx:3701-3731` builds the headless store without touching
        // the override `:3065` set; a control request may have moved it.
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original = crate::bootstrap::state::get_main_loop_model_override();
        let cli = crate::cli::parse_cli_config(&argv(&["--model", "sonnet"]));
        crate::bootstrap::state::set_main_loop_model_override(Some(Some("moved".into())));
        let settings = SettingsJson::default();
        let state =
            build_headless_initial_app_state(&settings, &[], true, &cli, Some("sonnet")).unwrap();
        assert_eq!(
            crate::bootstrap::state::get_main_loop_model_override(),
            Some(Some("moved".to_string()))
        );
        assert_eq!(state.main_loop_model.as_deref(), Some("moved"));
        crate::bootstrap::state::set_main_loop_model_override(original);
    }

    /// CC `main.tsx:3713-3715`: headless fast mode follows the launch
    /// `effectiveModel`, not an override a resumed agent moved since.
    #[test]
    fn headless_initial_fast_mode_follows_the_launch_model_not_the_override() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original = crate::bootstrap::state::get_main_loop_model_override();
        let cli = crate::cli::parse_cli_config(&argv(&["-p", "hi"]));
        let settings = SettingsJson {
            fast_mode: Some(true),
            ..SettingsJson::default()
        };
        let (opus, sonnet) = ("claude-opus-4-6", "claude-sonnet-4-5");
        crate::bootstrap::state::set_main_loop_model_override(Some(Some(opus.into())));
        let resumed_agent_moved_it =
            build_headless_initial_app_state(&settings, &[], true, &cli, Some(sonnet)).unwrap();
        let launched_on_it =
            build_headless_initial_app_state(&settings, &[], true, &cli, Some(opus)).unwrap();
        crate::bootstrap::state::set_main_loop_model_override(original);

        assert!(!resumed_agent_moved_it.fast_mode);
        assert!(launched_on_it.fast_mode);
    }

    #[test]
    fn build_initial_app_state_applies_cli_model_effort_verbose_and_permissions() {
        let cli = crate::cli::parse_cli_config(&argv(&[
            "--model",
            "sonnet",
            "--effort",
            "medium",
            "--verbose",
            "--permission-mode",
            "plan",
            "--allowedTools",
            "Read",
            "--disallowedTools",
            "Bash",
        ]));
        let settings = SettingsJson::default();
        let state = build_initial_app_state(&settings, &[], true, &cli).unwrap();

        assert_eq!(state.main_loop_model.as_deref(), Some("sonnet"));
        assert_eq!(
            state.effort_value,
            Some(crate::utils::effort::EffortValue::Named("medium".into()))
        );
        assert!(state.verbose);
        assert_eq!(
            state.tool_permission_context.mode,
            crate::types::permissions::PermissionMode::Plan
        );
        assert!(
            state
                .tool_permission_context
                .always_allow_rules
                .contains_key(&crate::types::permissions::PermissionRuleSource::CliArg)
        );
        assert!(
            state
                .tool_permission_context
                .always_deny_rules
                .contains_key(&crate::types::permissions::PermissionRuleSource::CliArg)
        );
    }

    #[test]
    fn initial_state_without_explicit_override_preserves_environment_model_precedence() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_override = crate::bootstrap::state::get_main_loop_model_override();
        let _model = EnvVarGuard::set("ANTHROPIC_MODEL", "claude-opus-4-6");
        let settings = SettingsJson {
            model: Some("claude-haiku-4-5-20251001".to_string()),
            ..SettingsJson::default()
        };
        let agents = ResolvedAgentLaunch {
            definitions: Arc::new(
                crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default(),
            ),
            main_thread_agent_definition: None,
        };

        let state = build_initial_app_state_with_thinking(
            &settings,
            &[],
            true,
            &crate::cli::CliConfig::default(),
            false,
            &agents,
        )
        .unwrap();

        assert_eq!(state.main_loop_model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(
            crate::bootstrap::state::get_main_loop_model_override(),
            None,
            "saved settings must not be installed as a runtime override"
        );

        crate::bootstrap::state::set_main_loop_model_override(previous_override);
    }

    /// Maps to: CC `main.tsx:3068`
    /// `setInitialMainLoopModel(getUserSpecifiedModelSetting() || null)` — the
    /// launch-time capture `modelOptions.ts:490` falls back to once `/model`
    /// clears the live setting. `||` rather than `??`, so an empty setting is
    /// captured as unset.
    #[test]
    fn startup_captures_the_launch_model_setting_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_override = crate::bootstrap::state::get_main_loop_model_override();
        let previous_initial = crate::bootstrap::state::get_initial_main_loop_model();
        let root = std::env::temp_dir().join(format!(
            "cometix-initial-model-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("settings.json"), "{}").unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _model = EnvVarGuard::unset("ANTHROPIC_MODEL");
        utils::settings::settings_cache::reset_settings_cache();

        let agents = ResolvedAgentLaunch {
            definitions: Arc::new(
                crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default(),
            ),
            main_thread_agent_definition: None,
        };
        let launch = |cli: &crate::cli::CliConfig| {
            crate::bootstrap::state::set_initial_main_loop_model(Some("stale".to_string()));
            apply_launch_model_override(cli, &agents);
            build_initial_app_state_with_thinking(
                &SettingsJson::default(),
                &[],
                true,
                cli,
                false,
                &agents,
            )
            .unwrap();
            crate::bootstrap::state::get_initial_main_loop_model()
        };

        let pinned = launch(&crate::cli::parse_cli_config(&argv(&[
            "--model",
            "claude-sonnet-4-5-20250929",
        ])));
        assert_eq!(pinned.as_deref(), Some("claude-sonnet-4-5-20250929"));
        assert_eq!(
            launch(&crate::cli::parse_cli_config(&argv(&["--model", ""]))),
            None
        );
        assert_eq!(launch(&crate::cli::CliConfig::default()), None);

        crate::bootstrap::state::set_main_loop_model_override(previous_override);
        crate::bootstrap::state::set_initial_main_loop_model(previous_initial);
        drop((_config, _model));
        utils::settings::settings_cache::reset_settings_cache();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn initial_state_uses_resolved_main_thread_agent_object_and_model_like_official() {
        let mut agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "reviewer",
            "reviews code",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::ProjectSettings,
        );
        agent.model = Some("sonnet".to_string());
        let agent = Arc::new(agent);
        let agents = ResolvedAgentLaunch {
            definitions: Arc::new(
                crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
                    active_agents: vec![agent.as_ref().clone()],
                    all_agents: vec![agent.as_ref().clone()],
                    failed_files: Vec::new(),
                    allowed_agent_types: None,
                },
            ),
            main_thread_agent_definition: Some(agent.clone()),
        };

        assert_eq!(
            apply_launch_model_override(&crate::cli::CliConfig::default(), &agents).as_deref(),
            Some(crate::utils::model::model::DEFAULT_SONNET_MODEL)
        );
        let state = build_initial_app_state_with_thinking(
            &SettingsJson::default(),
            &[],
            true,
            &crate::cli::CliConfig::default(),
            true,
            &agents,
        )
        .unwrap();

        assert_eq!(state.agent.as_deref(), Some("reviewer"));
        assert_eq!(
            state.main_loop_model.as_deref(),
            Some(crate::utils::model::model::DEFAULT_SONNET_MODEL)
        );
        assert_eq!(state.agent_definitions.active_agents.len(), 1);
    }

    /// CC `main.tsx:2983-3002` runs for both launches: the `--agent` (else
    /// settings `agent`) definition's type is stored, and nothing when the
    /// name matches no defined agent.
    #[test]
    fn launches_store_the_main_thread_agent_type_like_official() {
        let launch_type =
            |interactive: bool, cli_agent: Option<&str>, settings_agent: Option<&str>| {
                crate::bootstrap::state::set_main_thread_agent_type(Some("stale".to_string()));
                let mut cli = crate::cli::CliConfig::default();
                cli.agent = cli_agent.map(str::to_string);
                let settings = SettingsJson {
                    agent: settings_agent.map(str::to_string),
                    ..SettingsJson::default()
                };
                if interactive {
                    build_interactive_launch(&settings, &[], true, &cli).unwrap();
                } else {
                    apply_headless_launch_model(&settings, &cli);
                }
                crate::bootstrap::state::get_main_thread_agent_type()
            };
        let general = Some("general-purpose".to_string());
        for interactive in [true, false] {
            assert_eq!(
                [
                    launch_type(interactive, Some("general-purpose"), None),
                    launch_type(interactive, None, Some("general-purpose")),
                    launch_type(interactive, Some("no-such-agent"), Some("general-purpose")),
                    launch_type(interactive, Some(""), Some("general-purpose")),
                    launch_type(interactive, None, None),
                ],
                [general.clone(), general.clone(), None, None, None],
                "interactive: {interactive}"
            );
        }
    }

    #[test]
    fn build_interactive_launch_matches_official_repl_launch_props() {
        let mut cli = crate::cli::CliConfig::default();
        cli.debug_to_stderr = true;
        cli.disable_slash_commands = true;
        let launch = build_interactive_launch_with_system_prompts(
            &SettingsJson::default(),
            &[],
            true,
            &cli,
            Some(Arc::<str>::from("custom system")),
            Some(Arc::<str>::from("append system")),
        )
        .unwrap();

        assert!(launch.repl_props.debug);
        assert!(launch.repl_props.disable_slash_commands);
        assert_eq!(
            launch.repl_props.system_prompt.as_deref(),
            Some("custom system")
        );
        assert_eq!(
            launch.repl_props.append_system_prompt.as_deref(),
            Some("append system")
        );
    }

    #[test]
    fn processed_resume_is_applied_to_app_state_and_repl_initial_props_before_mount() {
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let cli = crate::cli::CliConfig::default();
        let mut launch =
            build_interactive_launch(&SettingsJson::default(), &[], true, &cli).unwrap();
        let log = crate::types::logs::LogOption {
            session_id: Some("startup-resume".to_string()),
            project_path: Some("/tmp/project".to_string()),
            messages: vec![serde_json::json!({
                "type": "user",
                "uuid": "resume-user",
                "timestamp": "2026-07-12T00:00:00.000Z",
                "message": {"role": "user", "content": "startup restored"}
            })],
            agent_name: Some("Restored".to_string()),
            agent_color: Some("blue".to_string()),
            ..crate::types::logs::LogOption::default()
        };
        let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
            Some(crate::utils::conversation_recovery::ResumeSource::Log(log)),
            None,
        )
        .expect("the log has messages");
        let processed = crate::utils::session_restore::process_resumed_conversation(
            loaded,
            launch.repl_props.main_thread_agent_definition.clone(),
            launch.initial_state.agent_definitions.clone(),
        )
        .expect("resume should process");

        processed.apply_to_app_state(&mut launch.initial_state);
        launch.repl_props.apply_processed_resume(&processed);

        let initial_messages = launch
            .repl_props
            .initial_messages
            .as_ref()
            .expect("REPL initialMessages");
        assert!(Arc::ptr_eq(initial_messages, &processed.messages));
        assert_eq!(
            launch.repl_props.initial_agent_name.as_deref(),
            Some("Restored")
        );
        assert_eq!(
            launch
                .initial_state
                .standalone_agent_context
                .as_ref()
                .map(|context| (context.name.as_str(), context.color.as_deref())),
            Some(("Restored", Some("blue")))
        );
        assert_eq!(
            launch
                .repl_props
                .initial_resume_restore_stores
                .session_id
                .as_deref(),
            Some("startup-resume")
        );
    }

    #[test]
    fn build_interactive_launch_matches_official_default_thinking_setting() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("MAX_THINKING_TOKENS");
        let cli = crate::cli::CliConfig::default();

        let enabled = build_interactive_launch(&SettingsJson::default(), &[], true, &cli).unwrap();
        assert_eq!(enabled.initial_state.thinking_enabled, Some(true));
        assert_eq!(enabled.repl_props.thinking_config, ThinkingConfig::Adaptive);

        let mut settings = SettingsJson::default();
        settings.always_thinking_enabled = Some(false);
        let disabled = build_interactive_launch(&settings, &[], true, &cli).unwrap();
        assert_eq!(disabled.initial_state.thinking_enabled, Some(false));
        assert_eq!(
            disabled.repl_props.thinking_config,
            ThinkingConfig::Disabled
        );
    }

    #[test]
    fn build_interactive_launch_matches_official_thinking_cli_precedence() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("MAX_THINKING_TOKENS");
        let settings = SettingsJson::default();
        let cli = crate::cli::parse_cli_config(&argv(&["--max-thinking-tokens", "8000"]));
        let launch = build_interactive_launch(&settings, &[], true, &cli).unwrap();
        assert_eq!(launch.initial_state.thinking_enabled, Some(true));
        assert_eq!(
            launch.repl_props.thinking_config,
            ThinkingConfig::Enabled {
                budget_tokens: Some(8000),
            }
        );

        // `--thinking` wins over max-thinking-tokens (CC main.tsx).
        let cli = crate::cli::parse_cli_config(&argv(&[
            "--thinking",
            "disabled",
            "--max-thinking-tokens",
            "8000",
        ]));
        let launch = build_interactive_launch(&settings, &[], true, &cli).unwrap();
        assert_eq!(launch.initial_state.thinking_enabled, Some(false));
        assert_eq!(launch.repl_props.thinking_config, ThinkingConfig::Disabled);
    }

    #[test]
    fn build_interactive_launch_matches_official_env_budget_precedence() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("MAX_THINKING_TOKENS", "4096tokens");
        let settings = SettingsJson::default();
        let cli = crate::cli::parse_cli_config(&argv(&["--max-thinking-tokens", "8000"]));
        let launch = build_interactive_launch(&settings, &[], true, &cli).unwrap();
        assert_eq!(launch.initial_state.thinking_enabled, Some(true));
        assert_eq!(
            launch.repl_props.thinking_config,
            ThinkingConfig::Enabled {
                budget_tokens: Some(4096),
            }
        );

        // A non-empty invalid env value is truthy in JS, parses to NaN, and
        // still prevents falling back to the CLI max-token value.
        crate::utils::process_env::set("MAX_THINKING_TOKENS", "invalid");
        let launch = build_interactive_launch(&settings, &[], true, &cli).unwrap();
        assert_eq!(launch.initial_state.thinking_enabled, Some(false));
        assert_eq!(launch.repl_props.thinking_config, ThinkingConfig::Disabled);
        crate::utils::process_env::remove("MAX_THINKING_TOKENS");
    }

    /// CC `main.tsx:1437` parses `--max-thinking-tokens` with `Number`, and
    /// `:3529-3540` enables only for `> 0` and disables only for `=== 0`:
    /// `0x10` is 16, `1e3` is 1000, an empty value is 0, `-0` is 0, while
    /// `32k` (NaN) and `-5` keep the default. A fraction is truncated and
    /// `Infinity` saturates (the integer representation of `budget_tokens`).
    /// The env value is still `parseInt(…, 10)`, so `0x10` there is 0.
    #[test]
    fn max_thinking_tokens_cli_value_matches_official_number_parsing() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("MAX_THINKING_TOKENS");
        let settings = SettingsJson::default();
        let resolve = |value: &str| {
            let cli = crate::cli::parse_cli_config(&argv(&["--max-thinking-tokens", value]));
            let launch = resolve_thinking_launch(&settings, &cli);
            (launch.enabled, launch.config)
        };
        let enabled = |budget: i64| {
            (
                true,
                ThinkingConfig::Enabled {
                    budget_tokens: Some(budget),
                },
            )
        };
        let cases = [
            ("0x10", enabled(16)),
            ("1e3", enabled(1000)),
            (" 12 ", enabled(12)),
            ("1.5", enabled(1)),
            ("Infinity", enabled(i64::MAX)),
            ("0", (false, ThinkingConfig::Disabled)),
            ("-0", (false, ThinkingConfig::Disabled)),
            ("", (false, ThinkingConfig::Disabled)),
            ("32k", (true, ThinkingConfig::Adaptive)),
            ("-5", (true, ThinkingConfig::Adaptive)),
        ];
        assert_eq!(
            cases.clone().map(|(value, _)| (value, resolve(value))),
            cases
        );

        let _env = EnvVarGuard::set("MAX_THINKING_TOKENS", "0x10");
        assert_eq!(resolve("8000"), (false, ThinkingConfig::Disabled));
        // The env value is `parseInt(…, 10)`: JS whitespace, and a Number
        // past i64 (which the integer budget saturates).
        let _env = EnvVarGuard::set("MAX_THINKING_TOKENS", "\u{feff}64k");
        assert_eq!(resolve("8000"), enabled(64));
        let _env = EnvVarGuard::set("MAX_THINKING_TOKENS", "\u{85}64");
        assert_eq!(resolve("8000"), (false, ThinkingConfig::Disabled));
        let _env = EnvVarGuard::set("MAX_THINKING_TOKENS", "100000000000000000000");
        assert_eq!(resolve("8000"), enabled(i64::MAX));
    }

    fn cli_args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_string()).collect()
    }

    /// Each of the four `main.tsx:1110-1111` disjuncts, alone.
    ///
    /// `stdout_is_tty: true` on the first three so the TTY leg cannot be what
    /// makes them pass — the whole expression is an `||`, and a test that let
    /// two legs fire at once would still be green with three of them deleted.
    #[test]
    fn is_non_interactive_follows_official_four_way_disjunction() {
        // hasPrintFlag — both spellings (`:1107`).
        assert!(compute_is_non_interactive(&cli_args(&["-p"]), true));
        assert!(compute_is_non_interactive(&cli_args(&["--print"]), true));
        assert!(compute_is_non_interactive(
            &cli_args(&["--print", "summarise this"]),
            true
        ));

        // hasInitOnlyFlag (`:1108`).
        assert!(compute_is_non_interactive(
            &cli_args(&["--init-only"]),
            true
        ));

        // hasSdkUrl (`:1109`) — `startsWith`, so the `=` form counts and there
        // is no `CliConfig` field behind it; the port parses no `--sdk-url`.
        assert!(compute_is_non_interactive(&cli_args(&["--sdk-url"]), true));
        assert!(compute_is_non_interactive(
            &cli_args(&["--sdk-url=ws://localhost:1234"]),
            true
        ));
        assert!(compute_is_non_interactive(
            &cli_args(&["--sdk-url", "ws://localhost:1234"]),
            true
        ));

        // !process.stdout.isTTY (`:1111`) — alone, with an empty argv.
        assert!(compute_is_non_interactive(&[], false));

        // All four off: the interactive session.
        assert!(!compute_is_non_interactive(&[], true));
        assert!(!compute_is_non_interactive(
            &cli_args(&["--model", "sonnet", "--verbose"]),
            true
        ));
    }

    /// The near-misses. `includes`/`startsWith` are exact on the first three
    /// legs, so a prefix match there would make `--print-mode` or `--pretty`
    /// headless, and `-p` must not be found inside a longer token.
    #[test]
    fn is_non_interactive_does_not_match_neighbouring_flags() {
        for arg in ["--printer", "--print-mode", "--pretty", "-print", "--init"] {
            assert!(
                !compute_is_non_interactive(&cli_args(&[arg]), true),
                "{arg} is not one of main.tsx:1107-1109's flags"
            );
        }
        // `--init-only` is `includes`, so only the exact token counts.
        assert!(!compute_is_non_interactive(
            &cli_args(&["--init-only-please"]),
            true
        ));
    }

    /// `main.tsx:1119-1120` — `setIsInteractive(!isNonInteractive)`, the effect
    /// the four legs exist to produce.
    #[test]
    fn apply_is_interactive_writes_the_official_state_slot() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _guard = crate::bootstrap::state::IsInteractiveGuard::capture();

        apply_is_interactive(&cli_args(&["-p", "hello"]), true);
        assert!(!crate::bootstrap::state::get_is_interactive());
        assert!(crate::bootstrap::state::get_is_non_interactive_session());

        apply_is_interactive(&[], true);
        assert!(crate::bootstrap::state::get_is_interactive());
        assert!(!crate::bootstrap::state::get_is_non_interactive_session());

        // A piped stdout is headless on its own, with no flag at all.
        apply_is_interactive(&[], false);
        assert!(!crate::bootstrap::state::get_is_interactive());
        assert!(crate::bootstrap::state::get_is_non_interactive_session());
    }

    /// `main.tsx:804-829`: a set entrypoint is kept, `mcp serve` (the first
    /// `mcp` only) and `CLAUDE_CODE_ACTION` name theirs, and otherwise the
    /// mode decides — so `-p` is `sdk-cli`, which `getBuiltInAgents` reads.
    #[test]
    fn initialize_entrypoint_names_the_mode_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _action = EnvVarGuard::unset("CLAUDE_CODE_ACTION");
        let entrypoint_after = |preset: Option<&str>, args: &[&str], is_non_interactive| {
            let _entrypoint = match preset {
                Some(value) => EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", value),
                None => EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT"),
            };
            initialize_entrypoint(&cli_args(args), is_non_interactive);
            crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT")
        };

        assert_eq!(
            entrypoint_after(None, &["-p", "hi"], true).as_deref(),
            Some("sdk-cli")
        );
        assert_eq!(entrypoint_after(None, &[], false).as_deref(), Some("cli"));
        assert_eq!(
            entrypoint_after(Some("sdk-ts"), &["-p"], true).as_deref(),
            Some("sdk-ts")
        );
        // An empty value is unset to the truthiness check.
        assert_eq!(
            entrypoint_after(Some(""), &[], false).as_deref(),
            Some("cli")
        );
        assert_eq!(
            entrypoint_after(None, &["--debug", "mcp", "serve"], true).as_deref(),
            Some("mcp")
        );
        assert_eq!(
            entrypoint_after(None, &["mcp", "list", "mcp", "serve"], true).as_deref(),
            Some("sdk-cli")
        );

        let _action = EnvVarGuard::set("CLAUDE_CODE_ACTION", "1");
        assert_eq!(
            entrypoint_after(None, &["-p"], true).as_deref(),
            Some("claude-code-github-action")
        );
        let built_in = crate::tools::agent_tool::built_in_agents::get_built_in_agents;
        let _action = EnvVarGuard::unset("CLAUDE_CODE_ACTION");
        // The SDK blank-slate switch would empty the list for any reason.
        let _blank = EnvVarGuard::unset("CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS");
        let _entrypoint = EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT");
        let listed = |agents: Vec<crate::tools::agent_tool::load_agents_dir::AgentDefinition>| {
            agents
                .into_iter()
                .map(|agent| agent.agent_type)
                .collect::<Vec<_>>()
        };
        assert!(listed(built_in()).contains(&"claude-code-guide".to_string()));
        initialize_entrypoint(&cli_args(&["-p"]), true);
        let headless = listed(built_in());
        assert!(
            headless.contains(&"general-purpose".to_string()),
            "{headless:?}"
        );
        assert!(
            !headless.contains(&"claude-code-guide".to_string()),
            "{headless:?}"
        );
    }

    /// `entrypoints/cli.rs#run` feeds `argv[1..]`; CC feeds
    /// `process.argv.slice(2)`. Both drop exactly the program name, and the
    /// binary name must not be scanned — a binary at `/tmp/--print` would
    /// otherwise flip the session.
    #[test]
    fn startup_scan_uses_the_official_argv_slice() {
        let full = argv(&["--print", "hi"]);
        let scanned: Vec<String> = full.iter().skip(1).cloned().collect();
        assert_eq!(scanned, cli_args(&["--print", "hi"]));
        assert!(compute_is_non_interactive(&scanned, true));

        let program_only = vec!["--print".to_string()];
        let scanned: Vec<String> = program_only.iter().skip(1).cloned().collect();
        assert!(!compute_is_non_interactive(&scanned, true));
    }

    /// The `tengu_brief_mode_enabled` events logged so far.
    fn brief_mode_events() -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_brief_mode_enabled")
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `main.tsx:6524-6553` with KAIROS_BRIEF on, as in the production
    /// build: `--brief` without the entitlement is logged as gated and opts
    /// nothing in; `CLAUDE_CODE_BRIEF` entitles, so it opts in.
    #[test]
    fn maybe_activate_brief_opts_in_only_under_the_entitlement() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
        {
            let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
            maybe_activate_brief(false);
            assert!(brief_mode_events().is_empty());
            maybe_activate_brief(true);
            assert!(!bootstrap::state::get_user_msg_opt_in());
            assert_eq!(
                brief_mode_events(),
                vec![serde_json::json!({ "enabled": false, "gated": true, "source": "flag" })]
            );
        }
        let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        maybe_activate_brief(false);
        assert!(bootstrap::state::get_user_msg_opt_in());
        assert_eq!(
            brief_mode_events()[1],
            serde_json::json!({ "enabled": true, "gated": false, "source": "env" })
        );
    }

    /// Without the brief build features neither opt-in is read.
    #[test]
    fn maybe_activate_brief_does_nothing_without_the_brief_build_features() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _feature = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
        let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        maybe_activate_brief(true);
        assert!(!bootstrap::state::get_user_msg_opt_in());
        assert!(brief_mode_events().is_empty());
    }

    fn launch_with_tools(tools: Option<&[&str]>) -> InteractiveLaunch {
        let cli = crate::cli::CliConfig {
            tools: tools.map(|tools| tools.iter().map(|tool| tool.to_string()).collect()),
            ..crate::cli::CliConfig::default()
        };
        build_interactive_launch(&SettingsJson::default(), &[], true, &cli).unwrap()
    }

    /// CC `main.tsx:2566-2589`, `:4035-4038` with KAIROS_BRIEF on, as in the
    /// production build: SendUserMessage or its legacy name in `--tools` opts
    /// an entitled session in, and the brief-only view starts on; without
    /// the entitlement nothing changes.
    #[test]
    fn listing_the_brief_tool_in_tools_starts_the_brief_only_view() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        for name in ["SendUserMessage", "Brief"] {
            let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
            let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
            let launch = launch_with_tools(Some(&["Read", name]));
            assert!(bootstrap::state::get_user_msg_opt_in(), "{name}");
            assert!(launch.initial_state.is_brief_only, "{name}");
        }
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
        let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let launch = launch_with_tools(Some(&["SendUserMessage"]));
        assert!(!bootstrap::state::get_user_msg_opt_in());
        assert!(!launch.initial_state.is_brief_only);
    }

    /// The brief-only view starts from the opt-in, whatever made it.
    #[test]
    fn the_brief_only_view_starts_from_the_opt_in() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        {
            let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
            assert!(!launch_with_tools(None).initial_state.is_brief_only);
        }
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        assert!(launch_with_tools(None).initial_state.is_brief_only);
    }

    /// Without the brief build features neither `--tools` nor the opt-in
    /// starts the view.
    #[test]
    fn no_brief_only_start_without_the_brief_build_features() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _feature = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        {
            let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
            let launch = launch_with_tools(Some(&["SendUserMessage"]));
            assert!(!bootstrap::state::get_user_msg_opt_in());
            assert!(!launch.initial_state.is_brief_only);
        }
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        assert!(!launch_with_tools(None).initial_state.is_brief_only);
    }
}
