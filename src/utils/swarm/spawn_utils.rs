//! Shared teammate spawn utilities.
//! Maps to: CC `utils/swarm/spawnUtils.ts`.
//!
//! `buildInheritedCliFlags` exists TWICE in CC and the two copies diverge.
//! This file owns `spawnUtils.ts:38-87`, whose ONLY caller is
//! `PaneBackendExecutor.ts:130` (verified: the only other import of this module
//! is `spawnMultiAgent.ts:52`, which takes `buildInheritedEnvVars` alone). It
//! appends `--teammate-mode` (`:77-78`) and has NO `auto` branch. The
//! module-local copy at `spawnMultiAgent.ts:208-260` — used by both spawn
//! handlers at `:418`/`:625` — does the opposite, and is ported next to its
//! declaration in `tools/shared/spawn_multi_agent.rs`. Do not merge them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::bootstrap::state::{
    get_chrome_flag_override, get_flag_settings_path, get_inline_plugins,
    get_main_loop_model_override,
};
use crate::types::permissions::PermissionMode;
use crate::utils::bash::shell_quote::quote;
use crate::utils::process_env::JsTruthy;
use crate::utils::swarm::backends::teammate_mode_snapshot::get_teammate_mode_from_snapshot;
use crate::utils::swarm::constants::TEAMMATE_COMMAND_ENV_VAR;

/// Maps to: CC `utils/swarm/spawnUtils.ts#TEAMMATE_ENV_VARS`.
pub const TEAMMATE_ENV_VARS: &[&str] = &[
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_REMOTE",
    "CLAUDE_CODE_REMOTE_MEMORY_DIR",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
];

/// Maps to: CC `getTeammateCommand()` pure selection rules.
pub fn get_teammate_command_from_parts(
    teammate_command_env: Option<&str>,
    current_executable: impl Into<PathBuf>,
) -> String {
    if let Some(command) = teammate_command_env.truthy() {
        return command.to_string();
    }
    current_executable.into().display().to_string()
}

/// Maps to: CC `getTeammateCommand()`.
pub fn get_teammate_command() -> String {
    let executable = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cometix"));
    get_teammate_command_from_parts(
        crate::utils::process_env::var(TEAMMATE_COMMAND_ENV_VAR).as_deref(),
        executable,
    )
}

/// Maps to: CC `spawnUtils.ts:38-87#buildInheritedCliFlags`: the leader's
/// permission mode and CLI overrides, read from the session state, as a
/// teammate's flags.
///
/// The `PaneBackendExecutor` copy: no `auto` branch, and `--teammate-mode` is
/// appended (`:77-78`). See the module doc for the spawnMultiAgent twin.
/// `getSessionBypassPermissionsMode()` has no Rust state yet; only the
/// `permissionMode` argument gives `--dangerously-skip-permissions`.
pub fn build_inherited_cli_flags(
    plan_mode_required: bool,
    permission_mode: Option<PermissionMode>,
) -> String {
    let mut flags = Vec::new();

    // CC `:45-56`.
    if !plan_mode_required {
        if permission_mode == Some(PermissionMode::BypassPermissions) {
            flags.push("--dangerously-skip-permissions".to_string());
        } else if let Some(PermissionMode::AcceptEdits) = permission_mode {
            flags.push("--permission-mode acceptEdits".to_string());
        }
        // CC `spawnUtils.ts:49-56` has no `auto` arm — deliberately. The
        // spawnMultiAgent copy (`:226-231`) does.
    }

    // CC `:58-62`, JS truthiness.
    if let Some(model_override) = get_main_loop_model_override()
        .flatten()
        .filter(|value| !value.is_empty())
    {
        flags.push(format!("--model {}", quote(&[&model_override])));
    }

    // CC `:64-68`.
    if let Some(settings_path) = get_flag_settings_path() {
        flags.push(format!(
            "--settings {}",
            quote(&[&settings_path.display().to_string()])
        ));
    }

    // CC `:70-74`.
    for plugin_dir in get_inline_plugins() {
        flags.push(format!(
            "--plugin-dir {}",
            quote(&[&plugin_dir.display().to_string()])
        ));
    }

    // CC `:76-78`.
    flags.push(format!(
        "--teammate-mode {}",
        get_teammate_mode_from_snapshot().as_str()
    ));

    // CC `:80-86`.
    if let Some(chrome) = get_chrome_flag_override() {
        flags.push(if chrome { "--chrome" } else { "--no-chrome" }.to_string());
    }

    flags.join(" ")
}

/// Maps to: CC `buildInheritedEnvVars()`.
pub fn build_inherited_env_vars_from_map(env: &BTreeMap<String, String>) -> String {
    let mut env_vars = vec![
        "CLAUDECODE=1".to_string(),
        "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1".to_string(),
    ];

    for key in TEAMMATE_ENV_VARS {
        if let Some(value) = env.get(*key).filter(|value| !value.is_empty()) {
            env_vars.push(format!("{key}={}", quote(&[value])));
        }
    }

    env_vars.join(" ")
}

/// Maps to: CC `buildInheritedEnvVars()`, which reads `process.env` — here the
/// environment carrier, so settings-applied variables reach the teammate.
pub fn build_inherited_env_vars() -> String {
    let env = crate::utils::process_env::snapshot()
        .iter()
        .filter_map(|(key, value)| Some((key.to_str()?.to_string(), value.to_str()?.to_string())))
        .collect::<BTreeMap<_, _>>();
    build_inherited_env_vars_from_map(&env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_teammate_command_prefers_override_like_official() {
        assert_eq!(
            get_teammate_command_from_parts(Some("/custom/claude"), "/bin/cometix"),
            "/custom/claude"
        );
        assert_eq!(
            get_teammate_command_from_parts(None, "/bin/cometix"),
            "/bin/cometix"
        );
    }

    #[test]
    fn build_inherited_env_vars_forwards_official_provider_and_proxy_subset() {
        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CODE_USE_VERTEX".to_string(), "1".to_string());
        env.insert(
            "ANTHROPIC_BASE_URL".to_string(),
            "https://example.test/with space".to_string(),
        );
        env.insert("UNRELATED".to_string(), "ignored".to_string());

        let rendered = build_inherited_env_vars_from_map(&env);
        assert!(rendered.starts_with("CLAUDECODE=1 CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1"));
        assert!(rendered.contains("CLAUDE_CODE_USE_VERTEX=1"));
        assert!(rendered.contains("ANTHROPIC_BASE_URL='https://example.test/with space'"));
        assert!(!rendered.contains("UNRELATED"));
    }

    /// CC `spawnUtils.ts:38-87`: the permission mode unless plan mode is
    /// required, then the session's `--model`, `--settings`, `--plugin-dir`,
    /// `--teammate-mode` and `--chrome` / `--no-chrome`.
    #[test]
    fn build_inherited_cli_flags_respects_plan_mode_and_the_session_cli_overrides() {
        use crate::bootstrap::state;
        let _lock = crate::utils::swarm::backends::registry::TEST_BACKEND_REGISTRY_LOCK
            .lock()
            .unwrap();
        crate::utils::swarm::backends::teammate_mode_snapshot::reset_teammate_mode_snapshot_for_test();
        crate::utils::swarm::backends::teammate_mode_snapshot::set_cli_teammate_mode_override(
            crate::utils::swarm::backends::teammate_mode_snapshot::TeammateMode::Tmux,
        );
        state::set_main_loop_model_override(Some(Some("claude model".to_string())));
        state::set_flag_settings_path(Some(PathBuf::from("/tmp/settings.json")));
        state::set_inline_plugins(vec![PathBuf::from("/tmp/plugin dir")]);
        state::set_chrome_flag_override(Some(false));

        let flags = build_inherited_cli_flags(false, Some(PermissionMode::AcceptEdits));
        assert_eq!(
            flags,
            "--permission-mode acceptEdits --model 'claude model' --settings /tmp/settings.json --plugin-dir '/tmp/plugin dir' --teammate-mode tmux --no-chrome"
        );

        state::set_chrome_flag_override(Some(true));
        assert!(build_inherited_cli_flags(false, None).ends_with("--teammate-mode tmux --chrome"));
        state::set_main_loop_model_override(None);
        state::set_flag_settings_path(None);
        state::set_inline_plugins(Vec::new());
        state::set_chrome_flag_override(None);
        assert_eq!(
            build_inherited_cli_flags(false, None),
            "--teammate-mode tmux"
        );

        let plan_flags = build_inherited_cli_flags(true, Some(PermissionMode::BypassPermissions));
        assert_eq!(plan_flags, "--teammate-mode tmux");
        assert_eq!(
            build_inherited_cli_flags(false, Some(PermissionMode::BypassPermissions)),
            "--dangerously-skip-permissions --teammate-mode tmux"
        );
        crate::utils::swarm::backends::teammate_mode_snapshot::reset_teammate_mode_snapshot_for_test();
    }

    #[test]
    fn external_permission_mode_helper_still_matches_permission_flag_copy() {
        assert_eq!(
            crate::utils::permissions::permission_mode::to_external_permission_mode(
                PermissionMode::AcceptEdits
            ),
            "acceptEdits"
        );
    }
}
