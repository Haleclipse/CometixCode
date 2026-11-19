//! Swarm reconnection: a teammate's team context at session start.
//!
//! Maps to: CC `utils/swarm/reconnection.ts` — `computeInitialTeamContext`
//! for a fresh spawn (the initial AppState) and
//! `initializeTeammateContextFromSession` for a resumed teammate session
//! (`useSwarmInitialization`'s resumed branch).

use std::collections::BTreeMap;

use crate::hooks::use_inbox_poller::InboxPollerTeamContext;

/// Maps to: CC `reconnection.ts:23-66` `computeInitialTeamContext` — the
/// `teamContext` of the initial AppState (`main.tsx:4155-4162`), for a
/// teammate whose identity came from the CLI: its team, the lead's id from the
/// team file, itself, and no teammates yet. `None` when this session is no
/// teammate or its team file cannot be read.
pub fn compute_initial_team_context() -> Option<InboxPollerTeamContext> {
    // `:27-34`: `!context?.teamName || !context?.agentName`.
    let Some(context) = crate::utils::teammate::get_dynamic_team_context()
        .filter(|context| !context.team_name.is_empty() && !context.agent_name.is_empty())
    else {
        crate::utils::debug::log_for_debugging(
            "[Reconnection] computeInitialTeamContext: No teammate context set (not a teammate)",
        );
        return None;
    };

    // `:38-47`.
    let Some(team_file) = crate::utils::swarm::team_helpers::read_team_file(&context.team_name)
    else {
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "[computeInitialTeamContext] Could not read team file for {}",
            context.team_name
        )));
        return None;
    };

    // `:51`: `!agentId`.
    let is_leader = context.agent_id.is_empty();
    crate::utils::debug::log_for_debugging(&format!(
        "[Reconnection] Computed initial team context for {} in team {}",
        if is_leader {
            "leader".to_string()
        } else {
            format!("teammate {}", context.agent_name)
        },
        context.team_name
    ));

    // `:57-65`.
    Some(InboxPollerTeamContext {
        team_file_path: crate::utils::swarm::team_helpers::get_team_file_path(&context.team_name),
        team_name: context.team_name,
        lead_agent_id: team_file.lead_agent_id,
        self_agent_id: Some(context.agent_id),
        self_agent_name: Some(context.agent_name),
        is_leader: Some(is_leader),
        self_agent_color: None,
        teammates: BTreeMap::new(),
    })
}

/// Maps to: CC `reconnection.ts:75-119` `initializeTeammateContextFromSession`
/// — a resumed session whose first message carries `teamName`/`agentName`
/// gets its team context from the team file: the lead's id, itself by name
/// (its id when the file still lists it), not the leader, no teammates.
pub fn initialize_teammate_context_from_session(
    store: &crate::state::store::AppStore,
    team_name: &str,
    agent_name: &str,
) {
    // `:81-90`.
    let Some(team_file) = crate::utils::swarm::team_helpers::read_team_file(team_name) else {
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "[initializeTeammateContextFromSession] Could not read team file for {team_name} (agent: {agent_name})"
        )));
        return;
    };

    // `:92-99`.
    let member = team_file
        .members
        .iter()
        .find(|member| member.name == agent_name);
    if member.is_none() {
        crate::utils::debug::log_for_debugging(&format!(
            "[Reconnection] Member {agent_name} not found in team {team_name} - may have been removed"
        ));
    }
    let agent_id = member.map(|member| member.agent_id.clone());

    // `:101-114`.
    let team_context = InboxPollerTeamContext {
        team_name: team_name.to_string(),
        team_file_path: crate::utils::swarm::team_helpers::get_team_file_path(team_name),
        lead_agent_id: team_file.lead_agent_id,
        self_agent_id: agent_id,
        self_agent_name: Some(agent_name.to_string()),
        is_leader: Some(false),
        self_agent_color: None,
        teammates: BTreeMap::new(),
    };
    store.replace_with(|state| {
        state.team_context = Some(std::sync::Arc::new(team_context));
    });

    // `:116-118`.
    crate::utils::debug::log_for_debugging(&format!(
        "[Reconnection] Initialized agent context from session for {agent_name} in team {team_name}"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::teammate::{
        DynamicTeamContext, TEST_TEAMMATE_CONTEXT_LOCK, clear_dynamic_team_context,
        set_dynamic_team_context,
    };
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn teammate(team_name: &str) -> DynamicTeamContext {
        DynamicTeamContext {
            agent_id: format!("reviewer@{team_name}"),
            agent_name: "reviewer".to_string(),
            team_name: team_name.to_string(),
            color: Some("green".to_string()),
            plan_mode_required: false,
            parent_session_id: None,
        }
    }

    /// Maps to: CC `reconnection.ts:23-66`: a teammate's own team, the lead's
    /// id from the team file, itself, no teammates; nothing for a session
    /// that is no teammate or whose team file is gone.
    #[test]
    fn a_pane_teammate_starts_with_its_own_team_context() {
        // The order the other holders take them: team lock, then env lock.
        let _team_lock = crate::utils::swarm::team_helpers::TEST_TEAM_HELPERS_LOCK
            .lock()
            .unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-reconnection-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");

        clear_dynamic_team_context();
        assert_eq!(compute_initial_team_context(), None);

        set_dynamic_team_context(Some(teammate("alpha")));
        assert_eq!(compute_initial_team_context(), None, "no team file yet");

        let team = crate::utils::swarm::team_helpers::create_team_record(
            "alpha".to_string(),
            None,
            Some(crate::utils::swarm::constants::TEAM_LEAD_NAME.to_string()),
            None,
            "/tmp".to_string(),
        );
        crate::utils::swarm::team_helpers::write_team_record_result(team).unwrap();

        assert_eq!(
            compute_initial_team_context(),
            Some(InboxPollerTeamContext {
                team_name: "alpha".to_string(),
                team_file_path: crate::utils::swarm::team_helpers::get_team_file_path("alpha"),
                lead_agent_id: "team-lead@alpha".to_string(),
                self_agent_id: Some("reviewer@alpha".to_string()),
                self_agent_name: Some("reviewer".to_string()),
                is_leader: Some(false),
                self_agent_color: None,
                teammates: BTreeMap::new(),
            })
        );

        clear_dynamic_team_context();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Maps to: CC `reconnection.ts:75-119`: a resumed session's context
    /// comes from its team file — none when the file is gone (`:81-90`
    /// returns), and no self id when the member has left it (`:92-99`, the
    /// context is still set).
    #[test]
    fn a_resumed_session_takes_its_team_context_from_the_team_file() {
        let _team_lock = crate::utils::swarm::team_helpers::TEST_TEAM_HELPERS_LOCK
            .lock()
            .unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-reconnection-resume-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );

        initialize_teammate_context_from_session(&store, "alpha", "reviewer");
        assert_eq!(store.get().team_context, None, "no team file");

        let team = crate::utils::swarm::team_helpers::create_team_record(
            "alpha".to_string(),
            None,
            Some(crate::utils::swarm::constants::TEAM_LEAD_NAME.to_string()),
            None,
            "/tmp".to_string(),
        );
        crate::utils::swarm::team_helpers::write_team_record_result(team).unwrap();
        initialize_teammate_context_from_session(&store, "alpha", "reviewer");
        assert_eq!(
            store.get().team_context.as_deref(),
            Some(&InboxPollerTeamContext {
                team_name: "alpha".to_string(),
                team_file_path: crate::utils::swarm::team_helpers::get_team_file_path("alpha"),
                lead_agent_id: "team-lead@alpha".to_string(),
                self_agent_id: None,
                self_agent_name: Some("reviewer".to_string()),
                is_leader: Some(false),
                self_agent_color: None,
                teammates: BTreeMap::new(),
            })
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
