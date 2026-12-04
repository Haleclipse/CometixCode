//! Teammate initialization: a swarm teammate's session-start setup.
//!
//! Maps to: CC `utils/swarm/teammateInit.ts`.

use std::sync::Arc;

use crate::services::hooks::HookEvent;
use crate::state::store::AppStore;
use crate::types::message::Message;
use crate::types::permissions::{
    PermissionBehavior, PermissionRuleValue, PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::debug::log_for_debugging;
use crate::utils::hooks::session_hooks::{FunctionHookOptions, add_function_hook};
use crate::utils::permissions::permission_update::apply_permission_update;
use crate::utils::swarm::constants::TEAM_LEAD_NAME;
use crate::utils::swarm::team_helpers::{read_team_file, set_member_active};
use crate::utils::teammate::get_teammate_color;
use crate::utils::teammate_mailbox::{
    TeammateMessageInput, create_idle_notification, get_last_peer_dm_summary, write_to_mailbox,
};

/// Maps to: CC `teammateInit.ts:28-129` `initializeTeammateHooks`.
///
/// `store` stands for CC's `setAppState`; `addFunctionHook` takes no store
/// here because the session-hook registry is process-local (see
/// `utils/hooks/session_hooks.rs`).
pub fn initialize_teammate_hooks(
    store: &AppStore,
    session_id: &str,
    team_name: &str,
    agent_id: &str,
    agent_name: &str,
) {
    // `:36-40`.
    let Some(team_file) = read_team_file(team_name) else {
        log_for_debugging(&format!(
            "[TeammateInit] Team file not found for team: {team_name}"
        ));
        return;
    };

    let lead_agent_id = team_file.lead_agent_id.as_str();

    // `:45-79`.
    if let Some(team_allowed_paths) = team_file
        .team_allowed_paths
        .as_ref()
        .filter(|paths| !paths.is_empty())
    {
        log_for_debugging(&format!(
            "[TeammateInit] Found {} team-wide allowed path(s)",
            team_allowed_paths.len()
        ));

        for allowed_path in team_allowed_paths {
            // For absolute paths (starting with /), prepend one / to create
            // the //path/** pattern; for relative paths, just use path/**.
            let rule_content = if allowed_path.path.starts_with('/') {
                format!("/{}/**", allowed_path.path)
            } else {
                format!("{}/**", allowed_path.path)
            };

            log_for_debugging(&format!(
                "[TeammateInit] Applying team permission: {} allowed in {} (rule: {rule_content})",
                allowed_path.tool_name, allowed_path.path
            ));

            let update = PermissionUpdate::AddRules {
                rules: vec![PermissionRuleValue::new(
                    allowed_path.tool_name.clone(),
                    Some(rule_content),
                )],
                behavior: PermissionBehavior::Allow,
                destination: PermissionUpdateDestination::Session,
            };
            store.replace_with(|state| {
                let next = apply_permission_update(&state.tool_permission_context, &update);
                state.set_tool_permission_context(next);
            });
        }
    }

    // `:82-83` `leadMember?.name || 'team-lead'`: an empty name falls back too.
    let lead_agent_name = team_file
        .members
        .iter()
        .find(|member| member.agent_id == lead_agent_id)
        .map(|member| member.name.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(TEAM_LEAD_NAME)
        .to_string();

    // `:86-91`.
    if agent_id == lead_agent_id {
        log_for_debugging(
            "[TeammateInit] This agent is the team leader - skipping idle notification hook",
        );
        return;
    }

    log_for_debugging(&format!(
        "[TeammateInit] Registering Stop hook for teammate {agent_name} to notify leader {lead_agent_name}"
    ));

    // `:98-128`.
    let team_name = team_name.to_string();
    let agent_name = agent_name.to_string();
    add_function_hook(
        session_id,
        HookEvent::Stop,
        // No matcher - applies to all Stop events.
        "",
        Arc::new(move |messages: Arc<[Message]>| {
            let team_name = team_name.clone();
            let agent_name = agent_name.clone();
            let lead_agent_name = lead_agent_name.clone();
            // The body holds no await, so it runs to the end on its first
            // poll, on the query's runtime thread: the 10s timeout cannot cut
            // it short. Its file reads and writes, plus the mailbox lock's
            // retries (about 275ms at worst), block that thread for as long;
            // CC's are async.
            Box::pin(async move {
                // `:105` `void setMemberActive(teamName, agentName, false)`:
                // its result is never looked at. Run in line, it lands before
                // the mailbox write, one of the orders CC's `void` allows.
                let _ = set_member_active(&team_name, &agent_name, false);

                // `:109-118`: the write completes before the hook returns.
                // CC passes no team name, so the inbox resolves as
                // `getInboxPath` does (`teammateMailbox.ts:57`, `teamName ||
                // getTeamName() || 'default'`): the teammate's own team for a
                // spawned teammate, `default` for a resumed session, which has
                // no dynamic team context.
                let notification = create_idle_notification(
                    &agent_name,
                    Some("available"),
                    get_last_peer_dm_summary(&messages).as_deref(),
                    None,
                    None,
                    None,
                );
                // `writeToMailbox` catches its own failures
                // (`teammateMailbox.ts:149-161`, `:184-186`), so the hook
                // logs them there and goes on as if sent. One failure is
                // not caught there: `ensureInboxDir` (`:139`) throws, which
                // CC reports as the hook's `hook_error_during_execution`
                // (`hooks.ts:4821-4836`). A callback here returns `bool` and
                // has no way to throw, so that failure counts as sent too.
                if let Err(error) = write_to_mailbox(
                    &lead_agent_name,
                    TeammateMessageInput {
                        from: agent_name.clone(),
                        text: notification.to_string(),
                        timestamp: chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        color: get_teammate_color(),
                        summary: None,
                    },
                    None,
                ) {
                    log_for_debugging(&format!(
                        "Failed to write to inbox for {lead_agent_name}: {error}"
                    ));
                }
                log_for_debugging(&format!(
                    "[TeammateInit] Sent idle notification to leader {lead_agent_name}"
                ));
                // Don't block the Stop.
                true
            })
        }),
        "Failed to send idle notification to team leader",
        Some(FunctionHookOptions {
            timeout: Some(10_000),
            ..Default::default()
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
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

    /// A scratch config root with the team-file and mailbox disk paths on,
    /// removed when this is dropped. It must outlive the test body.
    struct DiskScratch {
        root: std::path::PathBuf,
        _guards: [EnvVarGuard; 3],
    }

    impl Drop for DiskScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn disk_guards() -> DiskScratch {
        let root = std::env::temp_dir().join(format!(
            "cometix-teammate-init-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let guards = [
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
            EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1"),
            EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
        ];
        clear_all_session_hooks();
        DiskScratch {
            root,
            _guards: guards,
        }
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

    /// Written straight to the file, as the leader's process wrote it: the
    /// teammate's own process holds no team in memory.
    fn write_team(
        lead_agent_id: &str,
        members: Vec<TeamMemberRecord>,
        team_allowed_paths: Option<Vec<TeamAllowedPathRecord>>,
    ) {
        let record = TeamRecord {
            team_name: "alpha".to_string(),
            description: None,
            created_at_ms: 1,
            team_file_path: String::new(),
            lead_agent_id: lead_agent_id.to_string(),
            lead_session_id: None,
            hidden_pane_ids: None,
            team_allowed_paths,
            members,
        };
        let path = std::path::PathBuf::from(get_team_file_path("alpha"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();
    }

    fn teammate_context(agent_name: &str) -> DynamicTeamContext {
        DynamicTeamContext {
            agent_id: format!("{agent_name}@alpha"),
            agent_name: agent_name.to_string(),
            team_name: "alpha".to_string(),
            color: Some("green".to_string()),
            plan_mode_required: false,
            parent_session_id: None,
        }
    }

    fn run_stop_hooks(session_id: &str, messages: Vec<Message>) -> Vec<bool> {
        let hooks = get_session_function_hooks(session_id, Some(HookEvent::Stop));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let messages: Arc<[Message]> = messages.into();
        hooks
            .get(&HookEvent::Stop)
            .into_iter()
            .flatten()
            .flat_map(|matcher| matcher.hooks.iter())
            .map(|hook| runtime.block_on((hook.callback)(Arc::clone(&messages))))
            .collect()
    }

    /// The turn's last message: a SendMessage to a peer.
    fn peer_dm(to: &str, summary: &str) -> Message {
        Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::ToolUse(
                crate::types::message::ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu_peer".to_string()),
                    name: crate::tools::send_message_tool::prompt::SEND_MESSAGE_TOOL_NAME
                        .to_string(),
                    input: serde_json::json!({
                        "to": to,
                        "message": "the review is in your inbox",
                        "summary": summary,
                    }),
                },
            )],
            model: None,
            stop_reason: None,
            usage: None,
        })
    }

    /// Maps to: CC `teammateInit.ts:45-79` — every team-wide allowed path is a
    /// session allow rule, an absolute one as `//abs/**`; and `:86-91` — the
    /// leader registers no idle hook.
    #[test]
    fn allowed_paths_become_session_rules_and_the_leader_gets_no_hook() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _guards = disk_guards();
        write_team(
            "team-lead@alpha",
            vec![member("team-lead", "team-lead@alpha")],
            Some(vec![
                TeamAllowedPathRecord {
                    path: "/work/src".to_string(),
                    tool_name: "Edit".to_string(),
                    added_by: "team-lead".to_string(),
                    added_at_ms: 1,
                },
                TeamAllowedPathRecord {
                    path: "docs".to_string(),
                    tool_name: "Write".to_string(),
                    added_by: "team-lead".to_string(),
                    added_at_ms: 2,
                },
            ]),
        );
        let store = AppStore::new(AppState::default(), None);

        initialize_teammate_hooks(
            &store,
            "lead-session",
            "alpha",
            "team-lead@alpha",
            "team-lead",
        );

        assert_eq!(
            store.get().tool_permission_context.always_allow_rules[&PermissionRuleSource::Session],
            vec![
                PermissionRuleValue::new("Edit", Some("//work/src/**".to_string())),
                PermissionRuleValue::new("Write", Some("docs/**".to_string())),
            ]
        );
        assert!(get_session_function_hooks("lead-session", None).is_empty());
        clear_all_session_hooks();
    }

    /// Maps to: CC `teammateInit.ts:98-128`: a teammate's Stop marks it idle
    /// in the team file and puts an `available` idle notice in its lead's
    /// inbox — the lead found by `leadAgentId` — and never blocks the Stop.
    #[test]
    fn a_teammate_stop_marks_it_idle_and_tells_its_lead() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();
        let _guards = disk_guards();
        write_team(
            "boss@alpha",
            vec![
                member("boss", "boss@alpha"),
                member("reviewer", "reviewer@alpha"),
            ],
            None,
        );
        set_dynamic_team_context(Some(teammate_context("reviewer")));
        let store = AppStore::new(AppState::default(), None);

        initialize_teammate_hooks(
            &store,
            "teammate-session",
            "alpha",
            "reviewer@alpha",
            "reviewer",
        );

        let hooks = get_session_function_hooks("teammate-session", Some(HookEvent::Stop));
        let matchers = &hooks[&HookEvent::Stop];
        assert_eq!(matchers.len(), 1);
        assert_eq!(matchers[0].matcher, "");
        assert_eq!(matchers[0].hooks[0].timeout, Some(10_000));
        assert_eq!(
            matchers[0].hooks[0].error_message,
            "Failed to send idle notification to team leader"
        );

        assert_eq!(
            run_stop_hooks("teammate-session", vec![peer_dm("writer", "review done")]),
            vec![true]
        );

        let team = read_team_file("alpha").unwrap();
        assert_eq!(team.members[1].is_active, Some(false));
        // CC `teammateInit.ts:98-128`: the hook writes the team file and the
        // leader's inbox, never `teamContext` — the teammate does not come to
        // hold the team.
        assert!(store.get().team_context.is_none());
        let inbox = crate::utils::teammate_mailbox::read_mailbox("boss", Some("alpha"));
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].from, "reviewer");
        assert_eq!(inbox[0].color.as_deref(), Some("green"));
        let notice: serde_json::Value = serde_json::from_str(&inbox[0].text).unwrap();
        assert_eq!(notice["type"], "idle_notification");
        assert_eq!(notice["from"], "reviewer");
        assert_eq!(notice["idleReason"], "available");
        // `:111` `getLastPeerDmSummary(messages)`: the turn's DM to a peer.
        assert_eq!(notice["summary"], "[to writer] review done");

        clear_dynamic_team_context();
        clear_all_session_hooks();
    }

    /// Maps to: CC `teammateInit.ts:82-83` `leadMember?.name || 'team-lead'`.
    #[test]
    fn a_lead_missing_from_the_members_is_written_to_as_team_lead() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = TEST_TEAMMATE_CONTEXT_LOCK.lock().unwrap();
        let _guards = disk_guards();
        write_team(
            "gone@alpha",
            vec![member("reviewer", "reviewer@alpha")],
            None,
        );
        set_dynamic_team_context(Some(teammate_context("reviewer")));
        let store = AppStore::new(AppState::default(), None);

        initialize_teammate_hooks(
            &store,
            "teammate-session",
            "alpha",
            "reviewer@alpha",
            "reviewer",
        );
        assert_eq!(run_stop_hooks("teammate-session", Vec::new()), vec![true]);

        let inbox = crate::utils::teammate_mailbox::read_mailbox(TEAM_LEAD_NAME, Some("alpha"));
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].from, "reviewer");
        let notice: serde_json::Value = serde_json::from_str(&inbox[0].text).unwrap();
        assert!(
            notice.get("summary").is_none(),
            "no peer DM, no summary key"
        );

        clear_dynamic_team_context();
        clear_all_session_hooks();
    }

    /// Maps to: CC `teammateInit.ts:36-40`: without a team file nothing is
    /// set up.
    #[test]
    fn without_a_team_file_nothing_is_set_up() {
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _guards = disk_guards();
        let store = AppStore::new(AppState::default(), None);
        let before = store.get();

        initialize_teammate_hooks(
            &store,
            "teammate-session",
            "alpha",
            "reviewer@alpha",
            "reviewer",
        );

        assert!(Arc::ptr_eq(&before, &store.get()));
        assert!(get_session_function_hooks("teammate-session", None).is_empty());
    }
}
