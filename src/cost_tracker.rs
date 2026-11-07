//! Maps to: CC `cost-tracker.ts`.
//!
//! The totals themselves live in `bootstrap/state.rs`, as CC's live in
//! `bootstrap/state.ts`; this module re-exports the getters CC re-exports
//! (`:49-69`) and owns the session cost save and restore.
//!
//! Not yet ported: `formatCost`/`formatModelUsage`/`formatTotalCost`
//! (`:177-248`, still in `process_slash_command.rs`), `addToTotalModelUsage`
//! and `addToTotalSessionCost` (`:250-323`) — the billing chain's second batch
//! (`docs/BILLING_CHAIN_CENSUS.md`).

pub use crate::bootstrap::state::{
    add_to_total_lines_changed, get_model_usage, get_total_api_duration,
    get_total_api_duration_without_retries, get_total_cache_creation_input_tokens,
    get_total_cache_read_input_tokens, get_total_cost_usd as get_total_cost, get_total_duration,
    get_total_input_tokens, get_total_lines_added, get_total_lines_removed,
    get_total_output_tokens, get_total_web_search_requests, get_usage_for_model,
    has_unknown_model_cost, reset_cost_state, set_has_unknown_model_cost,
};

use crate::entrypoints::sdk::core_schemas::ModelUsage;

/// Maps to: CC `cost-tracker.ts:71-80` `StoredCostState`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredCostState {
    pub total_cost_usd: f64,
    pub total_api_duration: u64,
    pub total_api_duration_without_retries: u64,
    pub total_tool_duration: u64,
    pub total_lines_added: u64,
    pub total_lines_removed: u64,
    pub last_duration: Option<u64>,
    pub model_usage: Option<indexmap::IndexMap<String, ModelUsage>>,
}

/// CC passes a `StoredCostState` where `setCostStateForRestore` takes its
/// parameter object: the two types have the same fields.
impl From<StoredCostState> for crate::bootstrap::state::SetCostStateForRestoreParams {
    fn from(stored: StoredCostState) -> Self {
        Self {
            total_cost_usd: stored.total_cost_usd,
            total_api_duration: stored.total_api_duration,
            total_api_duration_without_retries: stored.total_api_duration_without_retries,
            total_tool_duration: stored.total_tool_duration,
            total_lines_added: stored.total_lines_added,
            total_lines_removed: stored.total_lines_removed,
            last_duration: stored.last_duration,
            model_usage: stored.model_usage,
        }
    }
}

/// Maps to: CC `cost-tracker.ts:87-123` `getStoredSessionCosts`: the saved
/// costs when `sessionId` is the session last saved, each model's usage with
/// its context window and default output cap.
pub fn get_stored_session_costs(session_id: &str) -> Option<StoredCostState> {
    let project = crate::utils::config::get_current_project_config();
    // Only return costs if this is the same session that was last saved.
    if project.last_session_id.as_deref() != Some(session_id) {
        return None;
    }
    // Build model usage with context windows.
    let model_usage = project.last_model_usage.map(|stored| {
        let betas = crate::bootstrap::state::get_sdk_betas().unwrap_or_default();
        stored
            .into_iter()
            .map(|(model, usage)| {
                let usage = ModelUsage {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cache_read_input_tokens: usage.cache_read_input_tokens,
                    cache_creation_input_tokens: usage.cache_creation_input_tokens,
                    web_search_requests: usage.web_search_requests,
                    cost_usd: usage.cost_usd,
                    context_window: u64::try_from(
                        crate::utils::context::get_context_window_for_model(&model, &betas),
                    )
                    .unwrap_or(0),
                    max_output_tokens: u64::from(
                        crate::utils::context::get_model_max_output_tokens(&model).default,
                    ),
                };
                (model, usage)
            })
            .collect()
    });
    Some(StoredCostState {
        total_cost_usd: project.last_cost.unwrap_or(0.0),
        total_api_duration: project.last_api_duration.unwrap_or(0.0).max(0.0) as u64,
        total_api_duration_without_retries: project
            .last_api_duration_without_retries
            .unwrap_or(0.0)
            .max(0.0) as u64,
        total_tool_duration: project.last_tool_duration.unwrap_or(0.0).max(0.0) as u64,
        total_lines_added: project.last_lines_added.unwrap_or(0),
        total_lines_removed: project.last_lines_removed.unwrap_or(0),
        last_duration: project.last_duration.map(|value| value.max(0.0) as u64),
        model_usage,
    })
}

/// Maps to: CC `cost-tracker.ts:130-137` `restoreCostStateForSession`.
pub fn restore_cost_state_for_session(session_id: &str) -> bool {
    let Some(data) = get_stored_session_costs(session_id) else {
        return false;
    };
    crate::bootstrap::state::set_cost_state_for_restore(data.into());
    true
}

/// Maps to: CC `cost-tracker.ts:143-175` `saveCurrentSessionCosts`. Without
/// `fpsTracker` (not ported) there are no FPS metrics, so
/// `lastFpsAverage`/`lastFpsLow1Pct` are `undefined`, as on CC's calls that
/// pass none.
pub fn save_current_session_costs() -> anyhow::Result<()> {
    let model_usage = get_model_usage()
        .into_iter()
        .map(|(model, usage)| {
            (
                model,
                crate::utils::config::ModelUsageStats {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cache_read_input_tokens: usage.cache_read_input_tokens,
                    cache_creation_input_tokens: usage.cache_creation_input_tokens,
                    web_search_requests: usage.web_search_requests,
                    cost_usd: usage.cost_usd,
                },
            )
        })
        .collect();
    crate::utils::config::save_current_project_config(|project| {
        project.last_cost = Some(get_total_cost());
        project.last_api_duration = Some(get_total_api_duration() as f64);
        project.last_api_duration_without_retries =
            Some(get_total_api_duration_without_retries() as f64);
        project.last_tool_duration =
            Some(crate::bootstrap::state::get_total_tool_duration() as f64);
        project.last_duration = Some(get_total_duration() as f64);
        project.last_lines_added = Some(get_total_lines_added());
        project.last_lines_removed = Some(get_total_lines_removed());
        project.last_total_input_tokens = Some(get_total_input_tokens());
        project.last_total_output_tokens = Some(get_total_output_tokens());
        project.last_total_cache_creation_input_tokens =
            Some(get_total_cache_creation_input_tokens());
        project.last_total_cache_read_input_tokens = Some(get_total_cache_read_input_tokens());
        project.last_total_web_search_requests = Some(get_total_web_search_requests());
        project.last_fps_average = None;
        project.last_fps_low_1_pct = None;
        project.last_model_usage = Some(model_usage);
        project.last_session_id = Some(crate::bootstrap::state::get_session_id());
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    #[test]
    fn restore_cost_state_for_session_matches_saved_project_session_only() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-cost-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let _project = PinnedProjectDir::at(&root);

        let mut project = crate::utils::config::ProjectConfig::default();
        project.last_session_id = Some("target-session".to_string());
        project.last_cost = Some(1.25);
        project.last_api_duration = Some(420.0);
        project.last_api_duration_without_retries = Some(300.0);
        project.last_tool_duration = Some(55.0);
        project.last_duration = Some(1_200.0);
        project.last_lines_added = Some(7);
        project.last_lines_removed = Some(3);
        project.last_total_input_tokens = Some(111);
        project.last_total_output_tokens = Some(22);
        project.last_model_usage = Some(indexmap::IndexMap::from([(
            "claude-sonnet-4-6".to_string(),
            crate::utils::config::ModelUsageStats {
                input_tokens: 10,
                output_tokens: 4,
                cost_usd: 0.25,
                ..crate::utils::config::ModelUsageStats::default()
            },
        )]));
        let mut global = crate::utils::config::GlobalConfig::default();
        global
            .projects
            .insert(crate::utils::config::get_project_path_for_config(), project);
        crate::utils::config::set_test_global_config(Some(global));
        reset_cost_state();

        assert!(!restore_cost_state_for_session("other-session"));
        assert!(restore_cost_state_for_session("target-session"));
        assert_eq!(get_total_cost(), 1.25);
        assert_eq!(get_total_api_duration(), 420);
        assert_eq!(get_total_api_duration_without_retries(), 300);
        assert_eq!(crate::bootstrap::state::get_total_tool_duration(), 55);
        assert_eq!(get_total_lines_added(), 7);
        assert_eq!(get_total_lines_removed(), 3);
        // The token totals are the restored model usage's sums
        // (`bootstrap/state.ts:704-710`), not the saved aggregate fields.
        assert_eq!(get_total_input_tokens(), 10);
        assert_eq!(get_total_output_tokens(), 4);
        let usage = &get_model_usage()["claude-sonnet-4-6"];
        assert_eq!(
            (usage.input_tokens, usage.output_tokens, usage.cost_usd),
            (10, 4, 0.25)
        );
        // `getStoredSessionCosts` adds the model's window and default output
        // cap: what CC reports for this model (`modelUsage` of a `-p` run).
        assert_eq!(
            (usage.context_window, usage.max_output_tokens),
            (200_000, 32_000)
        );
        assert!(get_total_duration() >= 1_200);

        reset_cost_state();
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn set_cost_state_for_restore_replaces_instead_of_accumulating() {
        reset_cost_state();
        crate::bootstrap::state::add_to_total_cost_state(9.0, ModelUsage::default(), "m");
        crate::bootstrap::state::add_to_total_duration_state(900, 800);
        crate::bootstrap::state::set_cost_state_for_restore(
            StoredCostState {
                total_cost_usd: 2.0,
                total_api_duration: 20,
                total_api_duration_without_retries: 18,
                total_tool_duration: 7,
                total_lines_added: 4,
                total_lines_removed: 1,
                last_duration: Some(30),
                model_usage: None,
            }
            .into(),
        );
        assert_eq!(get_total_cost(), 2.0);
        assert_eq!(get_total_api_duration(), 20);
        assert_eq!(get_total_api_duration_without_retries(), 18);
        assert_eq!(crate::bootstrap::state::get_total_tool_duration(), 7);
        assert_eq!(get_total_lines_added(), 4);
        assert_eq!(get_total_lines_removed(), 1);
        // `if (modelUsage)`: without one the existing breakdown stays.
        assert!(get_usage_for_model("m").is_some());
        reset_cost_state();
    }

    /// CC `bootstrap/state.ts:912-915`: `if (lastDuration)` — a missing or
    /// zero last duration leaves the wall duration's origin alone.
    #[test]
    fn a_falsy_last_duration_keeps_the_start_time_like_official() {
        reset_cost_state();
        let start = crate::bootstrap::state::cost_start_time();
        for last_duration in [None, Some(0)] {
            crate::bootstrap::state::set_cost_state_for_restore(
                StoredCostState {
                    last_duration,
                    ..StoredCostState::default()
                }
                .into(),
            );
            assert_eq!(crate::bootstrap::state::cost_start_time(), start);
        }
        crate::bootstrap::state::set_cost_state_for_restore(
            StoredCostState {
                last_duration: Some(5_000),
                ..StoredCostState::default()
            }
            .into(),
        );
        assert!(get_total_duration() >= 5_000);
        reset_cost_state();
    }

    /// CC `cost-tracker.ts:87-175` against `~/.claude.json` itself: CC's own
    /// keys — `lastAPIDuration`, `costUSD` keep their acronyms — are read
    /// back, and the save writes them, the totals summed from the model
    /// usage, each model's usage without the window and cap in the order the
    /// models were first used, and no FPS metrics.
    #[test]
    fn session_costs_use_the_official_config_keys() {
        use crate::utils::test_env::EnvVarGuard;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-cost-save-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let file = crate::utils::env::get_global_claude_file();
        let key = crate::utils::config::get_project_path_for_config();
        let session_id = crate::bootstrap::state::get_session_id();
        // What CC writes.
        std::fs::write(
            &file,
            serde_json::json!({"projects": {key.clone(): {
                "lastSessionId": session_id,
                "lastAPIDuration": 810,
                "lastAPIDurationWithoutRetries": 700,
                "lastFpsAverage": 60,
                "lastModelUsage": {"claude-sonnet-4-6": {
                    "inputTokens": 1, "outputTokens": 1, "cacheReadInputTokens": 0,
                    "cacheCreationInputTokens": 0, "webSearchRequests": 0, "costUSD": 1.25,
                }},
            }}})
            .to_string(),
        )
        .unwrap();
        let stored = get_stored_session_costs(&session_id).unwrap();
        assert_eq!(
            (
                stored.total_api_duration,
                stored.total_api_duration_without_retries
            ),
            (810, 700)
        );
        assert_eq!(
            stored.model_usage.unwrap()["claude-sonnet-4-6"].cost_usd,
            1.25
        );
        reset_cost_state();
        let usage = |input_tokens, cost_usd| ModelUsage {
            input_tokens,
            output_tokens: 2,
            cache_read_input_tokens: 3,
            cache_creation_input_tokens: 4,
            web_search_requests: 1,
            cost_usd,
            context_window: 200_000,
            max_output_tokens: 32_000,
        };
        crate::bootstrap::state::add_to_total_cost_state(0.5, usage(10, 0.5), "model-b");
        crate::bootstrap::state::add_to_total_cost_state(0.25, usage(20, 0.25), "model-a");
        crate::bootstrap::state::add_to_total_duration_state(40, 30);

        save_current_session_costs().unwrap();

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let saved = &saved["projects"][&key];
        assert_eq!(saved["lastCost"], serde_json::json!(0.75));
        assert_eq!(saved["lastAPIDuration"], serde_json::json!(40.0));
        assert_eq!(
            saved["lastAPIDurationWithoutRetries"],
            serde_json::json!(30.0)
        );
        assert_eq!(saved["lastTotalInputTokens"], serde_json::json!(30));
        assert_eq!(saved["lastTotalOutputTokens"], serde_json::json!(4));
        assert_eq!(saved["lastTotalCacheReadInputTokens"], serde_json::json!(6));
        assert_eq!(
            saved["lastTotalCacheCreationInputTokens"],
            serde_json::json!(8)
        );
        assert_eq!(saved["lastTotalWebSearchRequests"], serde_json::json!(2));
        assert!(saved.get("lastFpsAverage").is_none());
        assert!(saved.get("lastApiDuration").is_none());
        assert_eq!(saved["lastSessionId"], serde_json::json!(session_id));
        let models = saved["lastModelUsage"].as_object().unwrap();
        assert_eq!(models.keys().collect::<Vec<_>>(), ["model-b", "model-a"]);
        assert_eq!(
            models["model-b"],
            serde_json::json!({
                "inputTokens": 10,
                "outputTokens": 2,
                "cacheReadInputTokens": 3,
                "cacheCreationInputTokens": 4,
                "webSearchRequests": 1,
                "costUSD": 0.5,
            })
        );

        reset_cost_state();
        crate::utils::config::clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(root);
    }
}
