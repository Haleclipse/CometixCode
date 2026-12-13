//! Maps to: CC `dialogLaunchers.tsx`.
//!
//! Dialog launch functions remain separate from `repl_launcher` and own their
//! concrete `App → dialog` mount, matching the official launcher boundary.

use crate::components::app::{App, AppChildren};
use crate::screens::repl::ReplProps;
use crate::screens::resume_conversation::{ResumeConversation, ResumeFilterByPr};
use crate::state::store::AppStore;
use iocraft::prelude::*;

/// Maps to: CC `dialogLaunchers.tsx:170-201` `launchResumeChooser`.
///
/// CC awaits `worktreePathsPromise` together with dynamic imports. Rust's
/// retained `main` resolves the same worktree list after setup and passes it
/// here before this function mounts `App → ResumeConversation`.
pub fn launch_resume_chooser(
    app_store: AppStore,
    worktree_paths: Vec<String>,
    initial_search_query: Option<String>,
    filter_by_pr: Option<ResumeFilterByPr>,
    repl_props: ReplProps,
) -> AnyElement<'static> {
    // Maps to: CC `dialogLaunchers.tsx:191-197` — `<App><KeybindingSetup>
    // <ResumeConversation/>`. The REPL the picker opens mounts its own
    // KeybindingSetup inside this one, as CC's does.
    let children = AppChildren::new(move || {
        element! {
            crate::keybindings::keybinding_provider_setup::KeybindingSetup {
                ResumeConversation(
                    repl_props: repl_props.clone(),
                    worktree_paths: worktree_paths.clone(),
                    initial_search_query: initial_search_query.clone(),
                    filter_by_pr: filter_by_pr.clone(),
                )
            }
        }
        .into_any()
    });
    // Adopting the prebuilt store here is Contract B clause 1, not clause 6.
    // CC `main.tsx:5090-5118` runs `launchRepl` and `launchResumeChooser` as
    // MUTUALLY EXCLUSIVE branches, each passing one `initialState` and each
    // mounting exactly one `<App>` → one `AppStateProvider` → one store; and
    // `ResumeConversation.tsx:361-380` renders `<REPL/>` inside the picker's
    // own provider tree, so picker→REPL is single-store. CC therefore has one
    // main store per process, created by whichever branch mounts — which the
    // retained launch phase prebuilds and this branch adopts.
    //
    // (Clause 6 previously listed this call site as an auxiliary root that
    // should create its own store from `initialState`. That was written under
    // the two-store reading the 2nd addendum refuted, and is retracted: a
    // fresh store here would lack every launch-phase seed.)
    element! {
        App(
            app_store: Some(app_store),
            children: children,
        )
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};
    use futures::{StreamExt, stream};
    use std::fs;

    #[test]
    fn launch_resume_chooser_survives_loading_to_non_empty_selector_and_cancel() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_cwd = std::env::current_dir().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-dialog-launcher-nonempty-{}",
            uuid::Uuid::new_v4()
        ));
        let requested_cwd = root.join("repo");
        let projects = root.join("projects");
        fs::create_dir_all(&requested_cwd).unwrap();
        let _projects_guard =
            crate::utils::session_storage::set_test_projects_dir_override(&projects);
        std::env::set_current_dir(&requested_cwd).unwrap();
        // macOS canonicalizes /var to /private/var; session-directory keys must
        // use the same cwd spelling that production `current_dir()` returns.
        let cwd = std::env::current_dir().unwrap();
        let _project = PinnedProjectDir::at(&cwd);
        crate::utils::process_env::set("CLAUBBIT", "1");
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));

        let session_id = "11111111-2222-4333-8444-555555555555";
        let session_file = crate::utils::session_storage::get_session_file_path(
            &cwd.display().to_string(),
            session_id,
        );
        fs::create_dir_all(session_file.parent().unwrap()).unwrap();
        fs::write(
            &session_file,
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "user",
                    "uuid": "resume-picker-user",
                    "sessionId": session_id,
                    "cwd": cwd.display().to_string(),
                    "timestamp": "2026-07-12T00:00:00.000Z",
                    "message": {
                        "role": "user",
                        "content": "non-empty resume selector fixture"
                    }
                })
            ),
        )
        .unwrap();
        assert_eq!(
            crate::utils::session_storage::list_sessions(&cwd.display().to_string()).len(),
            1,
            "fixture must be discoverable at {}",
            session_file.display()
        );
        let initial = crate::main::build_initial_app_state(
            &crate::utils::settings::SettingsJson::default(),
            &[],
            true,
            &crate::cli::CliConfig::default(),
        )
        .unwrap();
        let launch = launch_resume_chooser(
            AppStore::new(initial, None),
            Vec::new(),
            None,
            None,
            ReplProps::default(),
        );
        let keybinding_runtime =
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings();
        let current_theme = *crate::utils::theme::current();
        let mut app = element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {
                ContextProvider(value: Context::owned(current_theme)) {
                    #(launch)
                }
            }
        };
        let (keys, events) = async_channel::unbounded();
        let mut render_loop =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 30),
            ));
        futures::executor::block_on(async {
            // Loading must reach a non-empty selector before Esc cancels; one
            // that never does leaves the test to the harness timeout.
            eprintln!("resume chooser: waiting for the loaded selector");
            while !render_loop
                .next()
                .await
                .expect("the chooser ended before its selector loaded")
                .to_string()
                .contains("non-empty resume selector fixture")
            {}
            keys.send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Esc,
            )))
            .await
            .unwrap();
            // Cancel exits (CC `process.exit(1)`), which ends the render loop.
            eprintln!("resume chooser: waiting for Esc to cancel");
            while render_loop.next().await.is_some() {}
        });

        std::env::set_current_dir(previous_cwd).unwrap();
        let _ = fs::remove_dir_all(root);
        crate::utils::config::set_test_global_config(None);
        crate::utils::process_env::remove("CLAUBBIT");
    }
}
