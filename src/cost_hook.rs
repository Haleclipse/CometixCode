//! Maps to: CC `costHook.ts`.

use iocraft::prelude::*;

/// Maps to: CC `costHook.ts:6-22` `useCostSummary`, mounted by the REPL
/// (`REPL.tsx:5100-5101`): the process's exit prints the session's cost
/// summary for users with Console billing access and saves the session's
/// costs. CC passes the FPS metrics (`useFpsMetrics`), which need
/// `fpsTracker`; it is not ported, so the save has none.
///
/// The listener is registered once, after the first render (CC's
/// `useEffect(..., [])`), and never removed. CC's effect cleanup
/// (`process.off('exit', f)`) runs only when the REPL unmounts, which in
/// inline mode never happens before the exit: `process.exit` runs the
/// listeners with the tree still mounted. Rust's normal exit ends the render
/// loop, dropping the tree, before `emit_exit`, so removing the listener at
/// unmount would skip the save on every `/exit`. (CC's REPL does not remount
/// in a session; neither does the port's.)
pub fn use_cost_summary(hooks: &mut Hooks) {
    hooks.use_effect(
        || {
            crate::utils::process_signals::on_exit(|| {
                if crate::utils::billing::has_console_billing_access() {
                    use std::io::Write;
                    let mut stdout = std::io::stdout().lock();
                    let _ = write!(stdout, "\n{}\n", crate::cost_tracker::format_total_cost());
                    let _ = stdout.flush();
                }

                if let Err(error) = crate::cost_tracker::save_current_session_costs() {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Failed to save current session costs during exit: {error}"
                    ));
                }
            });
        },
        (),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    #[component]
    fn Probe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use_cost_summary(&mut hooks);
        element!(Text(content: ""))
    }

    /// CC `costHook.ts:6-22`: once mounted, the process's exit saves the
    /// session's costs (logged out here, so nothing is printed).
    #[test]
    fn the_exit_saves_the_session_costs_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-cost-hook-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::cost_tracker::reset_cost_state();
        crate::bootstrap::state::add_to_total_cost_state(
            1.5,
            crate::entrypoints::sdk::core_schemas::ModelUsage::default(),
            "claude-sonnet-4-6",
        );
        let file = crate::utils::env::get_global_claude_file();

        let mut element = element!(Probe);
        element.render(Some(10));
        assert!(!file.exists(), "nothing is saved before the exit");
        crate::utils::process_signals::emit_exit();

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let project = &saved["projects"][crate::utils::config::get_project_path_for_config()];
        assert_eq!(project["lastCost"], serde_json::json!(1.5));
        assert_eq!(
            project["lastSessionId"],
            serde_json::json!(crate::bootstrap::state::get_session_id())
        );
        crate::cost_tracker::reset_cost_state();
        crate::utils::config::clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(root);
    }
}
