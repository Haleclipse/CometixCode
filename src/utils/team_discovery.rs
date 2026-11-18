//! Team discovery: the team this session leads and its teammates' status, as
//! the Teams UI in the footer shows them.
//!
//! Maps to: CC `utils/teamDiscovery.ts`.

use crate::utils::swarm::backends::types::PaneBackendType;

/// Maps to: CC `teamDiscovery.ts:11-16` `TeamSummary`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamSummary {
    pub name: String,
    pub member_count: usize,
    pub running_count: usize,
    pub idle_count: usize,
}

/// CC `TeammateStatus.status: 'running' | 'idle' | 'unknown'`; only the first
/// two are ever produced (`:55-56`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeammateRunStatus {
    Running,
    Idle,
}

/// Maps to: CC `teamDiscovery.ts:18-33` `TeammateStatus`, without the two
/// fields nothing reads: `agentType`, and `idleSince`, which
/// `getTeammateStatuses` never sets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TeammateStatus {
    pub(crate) name: String,
    pub(crate) agent_id: String,
    pub(crate) model: Option<String>,
    pub(crate) prompt: Option<String>,
    pub(crate) status: TeammateRunStatus,
    pub(crate) color: Option<String>,
    pub(crate) tmux_pane_id: String,
    pub(crate) cwd: String,
    pub(crate) worktree_path: Option<String>,
    pub(crate) is_hidden: bool,
    pub(crate) backend_type: Option<PaneBackendType>,
    pub(crate) mode: Option<String>,
}

/// Maps to: CC `teamDiscovery.ts:39-77` `getTeammateStatuses`: the team
/// file's members other than the lead, running unless `isActive` is false,
/// hidden when their pane is, with a backend only when it is a pane backend.
pub(crate) fn get_teammate_statuses(team_name: &str) -> Vec<TeammateStatus> {
    let Some(team_file) = crate::utils::swarm::team_helpers::read_team_file(team_name) else {
        return Vec::new();
    };
    let hidden_pane_ids = team_file.hidden_pane_ids.unwrap_or_default();
    team_file
        .members
        .into_iter()
        // CC `:50-52`.
        .filter(|member| member.name != crate::utils::swarm::constants::TEAM_LEAD_NAME)
        .map(|member| TeammateStatus {
            is_hidden: hidden_pane_ids.contains(&member.tmux_pane_id),
            // CC `:68-71` — `isPaneBackend(member.backendType)`.
            backend_type: match member.backend_type.as_deref() {
                Some("tmux") => Some(PaneBackendType::Tmux),
                Some("iterm2") => Some(PaneBackendType::ITerm2),
                _ => None,
            },
            // CC `:55-56` — active unless `isActive === false`.
            status: if member.is_active == Some(false) {
                TeammateRunStatus::Idle
            } else {
                TeammateRunStatus::Running
            },
            name: member.name,
            agent_id: member.agent_id,
            model: member.model,
            prompt: member.prompt,
            color: member.color,
            tmux_pane_id: member.tmux_pane_id,
            cwd: member.cwd,
            worktree_path: member.worktree_path,
            mode: member.mode,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn member(
        name: &str,
        pane: &str,
        backend: Option<&str>,
        is_active: Option<bool>,
    ) -> crate::utils::swarm::team_helpers::TeamMemberRecord {
        crate::utils::swarm::team_helpers::TeamMemberRecord {
            agent_id: format!("{name}@smoke"),
            name: name.to_string(),
            agent_type: Some("general-purpose".to_string()),
            model: Some("opus".to_string()),
            prompt: Some(format!("{name}'s prompt")),
            color: Some("blue".to_string()),
            plan_mode_required: None,
            joined_at_ms: 1,
            tmux_pane_id: pane.to_string(),
            cwd: "/repo".to_string(),
            worktree_path: None,
            session_id: None,
            subscriptions: Vec::new(),
            backend_type: backend.map(str::to_string),
            is_active,
            mode: Some("plan".to_string()),
        }
    }

    /// CC `teamDiscovery.ts:39-77`.
    #[test]
    fn teammate_statuses_follow_the_team_file_like_official() {
        let _lock = crate::utils::swarm::team_helpers::TEST_TEAM_HELPERS_LOCK
            .lock()
            .unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-team-discovery-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io_guard = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();

        assert!(get_teammate_statuses("smoke").is_empty(), "no team file");

        let mut team = crate::utils::swarm::team_helpers::create_team_record(
            "smoke".to_string(),
            None,
            Some(crate::utils::swarm::constants::TEAM_LEAD_NAME.to_string()),
            None,
            "/repo".to_string(),
        );
        team.members.extend([
            member("alpha", "%1", Some("tmux"), None),
            member("beta", "%2", Some("iterm2"), Some(false)),
            member("gamma", "in-process", Some("in-process"), Some(true)),
        ]);
        team.hidden_pane_ids = Some(vec!["%2".to_string()]);
        crate::utils::swarm::team_helpers::write_team_record_result(team).unwrap();
        // The file on disk, not the in-memory copy the write also keeps.
        crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();

        let statuses = get_teammate_statuses("smoke");
        assert_eq!(
            statuses
                .iter()
                .map(|status| (
                    status.name.as_str(),
                    status.status,
                    status.is_hidden,
                    status.backend_type
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "alpha",
                    TeammateRunStatus::Running,
                    false,
                    Some(PaneBackendType::Tmux)
                ),
                (
                    "beta",
                    TeammateRunStatus::Idle,
                    true,
                    Some(PaneBackendType::ITerm2)
                ),
                ("gamma", TeammateRunStatus::Running, false, None),
            ],
            "the lead is left out"
        );
        assert_eq!(statuses[0].agent_id, "alpha@smoke");
        assert_eq!(statuses[0].mode.as_deref(), Some("plan"));
        assert_eq!(statuses[0].prompt.as_deref(), Some("alpha's prompt"));

        crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();
        let _ = std::fs::remove_dir_all(root);
    }
}
