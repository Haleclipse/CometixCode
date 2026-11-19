//! Maps to: CC `hooks/useSwarmInitialization.ts`.
//!
//! Swarm initialization at REPL mount: a teammate's hooks and context.

use std::sync::Arc;

use iocraft::prelude::*;

use crate::types::message::Message;

/// Maps to: CC `useSwarmInitialization.ts:30-81`.
///
/// `first_message_team_info` is `initialMessages[0].teamName` / `.agentName`
/// (`:40-48`): the Rust `Message` carries no transcript stamp, so the resume
/// load hands the first entry's pair beside the messages
/// (`ProcessedResume::first_message_team_info`). It changes only with the
/// messages it was read from.
pub fn use_swarm_initialization(
    hooks: &mut Hooks,
    initial_messages: Option<&Arc<Vec<Message>>>,
    first_message_team_info: &crate::utils::session_storage::TeamInfo,
    enabled: bool,
) {
    let store = crate::state::app_state::use_set_app_state(hooks);
    // `[setAppState, initialMessages, enabled]`: the store handle is stable,
    // and the messages count by identity, as React compares them.
    let initial_messages_identity = initial_messages.map(|messages| Arc::as_ptr(messages) as usize);
    // `teamName && agentName` (`:50`): JS truthiness, so an empty string is
    // no name.
    let resumed_teammate = first_message_team_info
        .team_name
        .clone()
        .filter(|name| !name.is_empty())
        .zip(
            first_message_team_info
                .agent_name
                .clone()
                .filter(|name| !name.is_empty()),
        );
    hooks.use_effect(
        move || {
            if !enabled {
                return;
            }
            if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
                return;
            }
            // `:50-64`: a resumed agent session sets its team context from
            // the stored names, then its hooks with the id the team file
            // lists for that name.
            if let Some((team_name, agent_name)) = resumed_teammate.as_ref() {
                crate::utils::swarm::reconnection::initialize_teammate_context_from_session(
                    &store, team_name, agent_name,
                );
                let member_agent_id = crate::utils::swarm::team_helpers::read_team_file(team_name)
                    .and_then(|team_file| {
                        team_file
                            .members
                            .into_iter()
                            .find(|member| &member.name == agent_name)
                            .map(|member| member.agent_id)
                    });
                if let Some(agent_id) = member_agent_id {
                    crate::utils::swarm::teammate_init::initialize_teammate_hooks(
                        &store,
                        &crate::bootstrap::state::get_session_id(),
                        team_name,
                        &agent_id,
                        agent_name,
                    );
                }
                return;
            }
            // `:66-78`: fresh spawn or standalone session. The team context
            // itself belongs to the initial state (CC `main.tsx:4155-4162`
            // `computeInitialTeamContext`, `utils/swarm/reconnection.rs`), so
            // only the hooks are set up here.
            let Some(context) = crate::utils::teammate::get_dynamic_team_context() else {
                return;
            };
            if !context.team_name.is_empty()
                && !context.agent_id.is_empty()
                && !context.agent_name.is_empty()
            {
                crate::utils::swarm::teammate_init::initialize_teammate_hooks(
                    &store,
                    &crate::bootstrap::state::get_session_id(),
                    &context.team_name,
                    &context.agent_id,
                    &context.agent_name,
                );
            }
        },
        (initial_messages_identity, enabled),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::HookEvent;
    use crate::state::app_state_store::AppState;
    use crate::state::store::AppStore;
    use crate::types::permissions::PermissionRuleSource;
    use crate::utils::hooks::session_hooks::{clear_all_session_hooks, get_session_function_hooks};
    use crate::utils::swarm::team_helpers::{
        TEST_TEAM_HELPERS_LOCK, TeamAllowedPathRecord, TeamMemberRecord, TeamRecord,
        get_team_file_path,
    };
    use crate::utils::teammate::{
        DynamicTeamContext, TEST_TEAMMATE_CONTEXT_LOCK, clear_dynamic_team_context,
        set_dynamic_team_context,
    };
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use futures::StreamExt;

    #[derive(Default, Props)]
    struct SwarmInitializationProbeProps {
        first_message_team_info: crate::utils::session_storage::TeamInfo,
    }

    /// The hook under test, with what its effect leaves behind on screen: the
    /// session allow rules, this session's Stop function hooks and the team
    /// context.
    #[component]
    fn SwarmInitializationProbe(
        props: &SwarmInitializationProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        use_swarm_initialization(&mut hooks, None, &props.first_message_team_info, true);
        let rules = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state
                .tool_permission_context
                .always_allow_rules
                .get(&PermissionRuleSource::Session)
                .map_or(0, Vec::len)
        });
        let team = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.team_context.as_ref().map(|context| {
                format!(
                    "{}:{:?}:{}",
                    context.team_name,
                    context.is_leader,
                    context.self_agent_id.as_deref().unwrap_or("-")
                )
            })
        });
        let stop_hooks = get_session_function_hooks(
            &crate::bootstrap::state::get_session_id(),
            Some(HookEvent::Stop),
        )
        .get(&HookEvent::Stop)
        .map_or(0, Vec::len);
        element!(Text(content: format!(
            "rules={rules} stop_hooks={stop_hooks} team={}",
            team.unwrap_or_else(|| "none".to_string())
        )))
    }

    fn member(name: &str, agent_id: &str) -> TeamMemberRecord {
        TeamMemberRecord {
            agent_id: agent_id.to_string(),
            name: name.to_string(),
            agent_type: None,
            model: None,
            prompt: None,
            color: None,
            plan_mode_required: None,
            joined_at_ms: 1,
            tmux_pane_id: "%1".to_string(),
            cwd: "/tmp".to_string(),
            worktree_path: None,
            session_id: None,
            subscriptions: Vec::new(),
            backend_type: Some("tmux".to_string()),
            is_active: None,
            mode: None,
        }
    }

    /// Maps to: CC `useSwarmInitialization.ts:66-78`: a session started as a
    /// pane teammate sets up its teammate hooks once the REPL mounts — the
    /// team's allowed paths as session rules and the idle Stop hook under this
    /// session's id.
    #[tokio::test(flavor = "current_thread")]
    async fn a_pane_teammate_sets_up_its_hooks_on_mount() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-swarm-initialization-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        clear_all_session_hooks();
        let record = TeamRecord {
            team_name: "alpha".to_string(),
            description: None,
            created_at_ms: 1,
            team_file_path: String::new(),
            lead_agent_id: "team-lead@alpha".to_string(),
            lead_session_id: None,
            hidden_pane_ids: None,
            team_allowed_paths: Some(vec![TeamAllowedPathRecord {
                path: "/work".to_string(),
                tool_name: "Edit".to_string(),
                added_by: "team-lead".to_string(),
                added_at_ms: 1,
            }]),
            members: vec![
                member("team-lead", "team-lead@alpha"),
                member("reviewer", "reviewer@alpha"),
            ],
        };
        let path = std::path::PathBuf::from(get_team_file_path("alpha"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();
        set_dynamic_team_context(Some(DynamicTeamContext {
            agent_id: "reviewer@alpha".to_string(),
            agent_name: "reviewer".to_string(),
            team_name: "alpha".to_string(),
            color: None,
            plan_mode_required: false,
            parent_session_id: None,
        }));

        let store = AppStore::new(AppState::default(), None);
        let mut app = element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(|| {
                    element!(SwarmInitializationProbe).into_any()
                }),
            )
        }
        .into_any();
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(80, 2)),
        );
        // The guard only stops a hang; the frame decides.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let frame = frames.next().await.expect("the probe ended").to_string();
                if frame.contains("rules=1 stop_hooks=1") {
                    break;
                }
            }
        })
        .await
        .expect("the effect set up the teammate hooks");

        clear_dynamic_team_context();
        clear_all_session_hooks();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Mounts the probe for a resumed session whose first message carries
    /// `team_name`/`agent_name`, with no CLI teammate identity, and returns
    /// the first frame showing a team context.
    async fn resumed_session_frame(agent_name: &str) -> String {
        let root = std::env::temp_dir().join(format!(
            "cometix-swarm-resume-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        clear_all_session_hooks();
        clear_dynamic_team_context();
        let record = TeamRecord {
            team_name: "alpha".to_string(),
            description: None,
            created_at_ms: 1,
            team_file_path: String::new(),
            lead_agent_id: "team-lead@alpha".to_string(),
            lead_session_id: None,
            hidden_pane_ids: None,
            team_allowed_paths: Some(vec![TeamAllowedPathRecord {
                path: "/work".to_string(),
                tool_name: "Edit".to_string(),
                added_by: "team-lead".to_string(),
                added_at_ms: 1,
            }]),
            members: vec![
                member("team-lead", "team-lead@alpha"),
                member("reviewer", "reviewer@alpha"),
            ],
        };
        let path = std::path::PathBuf::from(get_team_file_path("alpha"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();

        let first_message_team_info = crate::utils::session_storage::TeamInfo {
            team_name: Some("alpha".to_string()),
            agent_name: Some(agent_name.to_string()),
        };
        let store = AppStore::new(AppState::default(), None);
        let mut app = element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(move || {
                    element!(SwarmInitializationProbe(
                        first_message_team_info: first_message_team_info.clone(),
                    ))
                    .into_any()
                }),
            )
        }
        .into_any();
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(80, 2)),
        );
        // The guard only stops a hang; the frame decides.
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let frame = frames.next().await.expect("the probe ended").to_string();
                if !frame.contains("team=none") && frame.contains("team=") {
                    break frame;
                }
            }
        })
        .await
        .expect("the effect set the team context");
        clear_all_session_hooks();
        let _ = std::fs::remove_dir_all(root);
        frame
    }

    /// Maps to: CC `useSwarmInitialization.ts:50-64` and
    /// `reconnection.ts:75-119`: a resumed teammate session — `teamName` and
    /// `agentName` on its first message — takes its team context from the
    /// team file (not the leader, itself by the id the file lists, no
    /// teammates) and its idle Stop hook.
    #[tokio::test(flavor = "current_thread")]
    async fn a_resumed_teammate_session_restores_its_team_context_and_hooks() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();

        let frame = resumed_session_frame("reviewer").await;
        assert!(
            frame.contains("rules=1 stop_hooks=1 team=alpha:Some(false):reviewer@alpha"),
            "{frame}"
        );
    }

    /// The same branch for a leader transcript stamped `agentName: "team-lead"`
    /// (Rust wrote one before its leader context stopped carrying
    /// `selfAgentName`): CC's names-only check takes it as resumed, so the
    /// context is set with `isLeader: false`, and `teammateInit.ts:86-91`
    /// registers no Stop hook for the lead's own id.
    #[tokio::test(flavor = "current_thread")]
    async fn a_resumed_session_named_as_the_lead_gets_no_idle_hook() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();

        let frame = resumed_session_frame("team-lead").await;
        assert!(
            // The team's allowed paths come first (`teammateInit.ts:44-79`).
            frame.contains("rules=1 stop_hooks=0 team=alpha:Some(false):team-lead@alpha"),
            "{frame}"
        );
    }
}
