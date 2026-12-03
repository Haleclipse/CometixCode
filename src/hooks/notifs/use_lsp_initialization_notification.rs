//! Maps to: CC `hooks/notifs/useLspInitializationNotification.tsx`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use iocraft::prelude::*;

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};
use crate::services::lsp::manager::{
    InitializationStatus, get_initialization_status, get_lsp_server_manager,
};
use crate::services::lsp::types::LspServerState;
use crate::state::store::UpdateDecision;
use crate::types::plugin::PluginError;

/// Maps to: CC `:14` `LSP_POLL_INTERVAL_MS`.
const LSP_POLL_INTERVAL_MS: u64 = 5000;

/// Maps to: CC `useLspInitializationNotification()` (`:25-141`). Polls the
/// LSP status and shows a notification when the manager's initialization
/// fails or a server enters an error state, adding the error to
/// `plugins.errors` for /doctor. Called from `Repl`, as CC's is from
/// `REPL.tsx`.
pub fn use_lsp_initialization_notification(hooks: &mut Hooks) {
    let notifications = crate::context::notifications::use_notifications(hooks);
    let set_app_state = crate::state::app_state::use_set_app_state(hooks);
    // CC `:28-34`: a lazy initializer, so the env check runs once at mount.
    // The build inlines ENABLE_LSP_TOOL as "true".
    let should_poll = hooks.use_state(|| crate::utils::env_utils::is_env_truthy(Some("true")));
    // Track which errors we've already notified about to avoid duplicates
    let notified_errors = hooks.use_ref(HashSet::<String>::new);

    // CC `:38-99`.
    let add_error = move |source: &str, error_message: &str| {
        let mut notified_errors = notified_errors;
        let error_key = format!("{source}:{error_message}");
        if !notified_errors.write().insert(error_key) {
            return; // Already notified
        }

        crate::utils::debug::log_for_debugging(&format!("LSP error: {source} - {error_message}"));

        // Add error to appState.plugins.errors
        set_app_state.set_state(|prev| {
            // Check if this error already exists to avoid duplicates
            let existing_keys = prev
                .plugins
                .errors
                .iter()
                .map(|error| match error {
                    PluginError::GenericError { source, error, .. } => {
                        format!("generic-error:{source}:{error}")
                    }
                    _ => {
                        let value = serde_json::to_value(error).expect("PluginError serializes");
                        format!("{}:{}", value["type"].as_str().unwrap(), error.source())
                    }
                })
                .collect::<HashSet<_>>();

            let state_error_key = format!("generic-error:{source}:{error_message}");
            if existing_keys.contains(&state_error_key) {
                return UpdateDecision::Same(());
            }

            let mut next = (**prev).clone();
            Arc::make_mut(&mut next.plugins)
                .errors
                .push(PluginError::GenericError {
                    source: source.to_string(),
                    plugin: None,
                    error: error_message.to_string(),
                });
            UpdateDecision::Replace {
                next: Arc::new(next),
                result: (),
            }
        });

        // Show notification - extract plugin name from source like "plugin:typescript-lsp:typescript"
        let display_name = if source.starts_with("plugin:") {
            source.split(':').nth(1).unwrap_or(source)
        } else {
            source
        };
        let heading = format!("LSP for {display_name} failed");
        let mut notifications = notifications.clone();
        notifications.add_notification(
            Notification::text(
                format!("lsp-error-{source}"),
                format!("{heading} · /plugin for details"),
                NotificationPriority::Medium,
            )
            .with_segments(vec![
                NotificationSegment::text(heading).with_color(NotificationColor::Error),
                NotificationSegment::text(" · /plugin for details").with_dim(true),
            ])
            .with_timeout_ms(8000),
        );
    };

    // CC `:101-132`.
    let poll = move || {
        if crate::bootstrap::state::get_is_remote_mode() {
            return;
        }
        // Skip during scroll drain — iterating all LSP servers + setAppState
        // competes for the event loop with scroll frames. Next interval picks up.
        if crate::bootstrap::state::get_is_scroll_draining() {
            return;
        }

        // Check manager initialization status
        match get_initialization_status() {
            InitializationStatus::Failed { error } => {
                add_error("lsp-manager", &error);
                let mut should_poll = should_poll;
                should_poll.set(false);
                return;
            }
            InitializationStatus::Pending | InitializationStatus::NotStarted => {
                // Still initializing, continue polling
                return;
            }
            InitializationStatus::Success => {}
        }

        // Manager initialized successfully - check for server errors
        if let Some(manager) = get_lsp_server_manager() {
            for (server_name, server) in manager.get_all_servers() {
                if server.state() == LspServerState::Error {
                    if let Some(last_error) = server.last_error() {
                        add_error(&server_name, &last_error);
                    }
                }
            }
        }
        // Continue polling to detect future server errors
    };

    let should_poll_now = should_poll.get();
    hooks.use_interval(
        poll.clone(),
        should_poll_now.then_some(Duration::from_millis(LSP_POLL_INTERVAL_MS)),
    );

    // Initial poll on mount
    hooks.use_effect(
        move || {
            if crate::bootstrap::state::get_is_remote_mode() || !should_poll_now {
                return;
            }
            poll();
        },
        should_poll_now,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::lsp::config::AllLspServers;
    use crate::services::lsp::manager::{
        initialize_lsp_server_manager_for_testing, reset_lsp_manager_for_testing,
        wait_for_initialization,
    };
    use crate::services::lsp::server_manager::create_lsp_server_manager_with_config_loader;
    use crate::services::lsp::types::{LspServerConfig, ScopedLspServerConfig};
    use crate::state::app_state_store::AppState;
    use crate::state::store::AppStore;
    use crate::utils::test_env::TEST_ENV_LOCK;
    use futures::StreamExt;

    /// Draws whether its own mount effect has run, the plugin error count and
    /// the notifications, so each change brings a frame. Its effect comes
    /// after the hook's, so a frame showing `mounted=true` follows the hook's
    /// initial poll.
    #[component]
    fn LspHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use_lsp_initialization_notification(&mut hooks);
        let mut mounted = hooks.use_state(|| false);
        hooks.use_effect(move || mounted.set(true), ());
        let (notifications, errors) = crate::state::app_state::use_app_state(&mut hooks, |state| {
            (Arc::clone(&state.notifications), state.plugins.errors.len())
        });
        let texts = notifications
            .current
            .iter()
            .chain(notifications.queue.iter())
            .map(|notification| notification.text.clone())
            .collect::<Vec<_>>()
            .join(" | ");
        element! {
            Text(content: format!("mounted={} errors={errors} {texts}", mounted.get()))
        }
    }

    /// Mounts the harness over `store` and returns the first frame `holds`
    /// accepts.
    async fn first_frame(store: AppStore, describe: &str, holds: impl Fn(&str) -> bool) -> String {
        let mut app = element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store),
                children: crate::state::app_state::ProviderChildren::new(|| element! {
                    LspHarness
                }.into_any()),
            )
        };
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(160, 10)),
        );
        eprintln!("lsp notification: waiting for {describe}");
        loop {
            let text = frames.next().await.expect("the harness ended").to_string();
            if holds(&text) {
                return text.trim().to_string();
            }
        }
    }

    fn failing_manager() {
        initialize_lsp_server_manager_for_testing(create_lsp_server_manager_with_config_loader(
            Arc::new(|| anyhow::bail!("plugin cache unreadable")),
        ));
    }

    fn server_config(extension: &str, language: &str) -> ScopedLspServerConfig {
        ScopedLspServerConfig {
            config: LspServerConfig {
                command: "definitely-not-a-cometix-lsp-server".to_string(),
                extension_to_language: [(extension.to_string(), language.to_string())]
                    .into_iter()
                    .collect(),
                ..LspServerConfig::default()
            },
            server_name: Some(language.to_string()),
            scope: None,
            source: None,
        }
    }

    /// CC `:110-114`, `:38-99`, `:137-140`: the poll on mount reports a
    /// failed initialization as "lsp-manager" with CC's notification and
    /// records the error for /doctor — but not a second time in a store that
    /// already holds it, where the notification still shows.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_initialization_notifies_and_records_the_error_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // The notification timeouts run on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        reset_lsp_manager_for_testing();
        failing_manager();
        wait_for_initialization().await;

        let store = AppStore::new(AppState::default(), None);
        let text = first_frame(store.clone(), "the mount effects", |text| {
            text.contains("mounted=true")
        })
        .await;
        assert_eq!(
            text,
            "mounted=true errors=1 LSP for lsp-manager failed · /plugin for details"
        );
        let state = store.get();
        let notice = state.notifications.current.clone().expect("shown");
        assert_eq!(notice.key, "lsp-error-lsp-manager");
        assert_eq!(notice.priority, NotificationPriority::Medium);
        assert_eq!(notice.timeout_ms, Some(8000));
        assert_eq!(
            notice.segments,
            vec![
                NotificationSegment::text("LSP for lsp-manager failed")
                    .with_color(NotificationColor::Error),
                NotificationSegment::text(" · /plugin for details").with_dim(true),
            ]
        );
        assert_eq!(
            state.plugins.errors,
            vec![PluginError::GenericError {
                source: "lsp-manager".to_string(),
                plugin: None,
                error: "plugin cache unreadable".to_string(),
            }]
        );

        let mut seeded = AppState::default();
        Arc::make_mut(&mut seeded.plugins).errors = state.plugins.errors.clone();
        let store = AppStore::new(seeded, None);
        let text = first_frame(store.clone(), "the mount effects", |text| {
            text.contains("mounted=true")
        })
        .await;
        assert_eq!(
            text,
            "mounted=true errors=1 LSP for lsp-manager failed · /plugin for details"
        );
        assert_eq!(store.get().plugins.errors.len(), 1);
        reset_lsp_manager_for_testing();
    }

    /// CC `:121-130`: once the manager is up, a server in the error state is
    /// reported under its own name — a plugin's by the plugin part of
    /// `plugin:<plugin>:<server>`. A server that is not in the error state is
    /// not reported even with a last error: one stopped after a failed start
    /// keeps the error (`LSPServerInstance.ts:274-290`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_in_error_notifies_under_its_plugin_name_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        reset_lsp_manager_for_testing();
        let configs = AllLspServers {
            servers: [
                (
                    "plugin:typescript-lsp:typescript".to_string(),
                    server_config(".ts", "typescript"),
                ),
                ("rust".to_string(), server_config(".rs", "rust")),
            ]
            .into_iter()
            .collect(),
        };
        initialize_lsp_server_manager_for_testing(create_lsp_server_manager_with_config_loader(
            Arc::new(move || Ok(configs.clone())),
        ));
        wait_for_initialization().await;
        assert_eq!(get_initialization_status(), InitializationStatus::Success);
        // Starting either server fails: neither command exists.
        let manager = get_lsp_server_manager().expect("initialized");
        for file in ["src/index.ts", "src/main.rs"] {
            let _ = manager
                .send_request(file, "textDocument/hover", serde_json::json!({}))
                .await;
        }
        let instance = |name: &str| {
            manager
                .get_all_servers()
                .into_iter()
                .find_map(|(server_name, server)| (server_name == name).then_some(server))
                .expect("configured")
        };
        let typescript = instance("plugin:typescript-lsp:typescript");
        assert_eq!(typescript.state(), LspServerState::Error);
        let last_error = typescript.last_error().expect("start failure recorded");
        let rust = instance("rust");
        rust.stop().await.unwrap();
        assert_eq!(rust.state(), LspServerState::Stopped);
        assert!(rust.last_error().is_some(), "stopping keeps the last error");

        let store = AppStore::new(AppState::default(), None);
        let text = first_frame(store.clone(), "the mount effects", |text| {
            text.contains("mounted=true")
        })
        .await;
        assert_eq!(
            text,
            "mounted=true errors=1 LSP for typescript-lsp failed · /plugin for details"
        );
        assert_eq!(
            store.get().plugins.errors,
            vec![PluginError::GenericError {
                source: "plugin:typescript-lsp:typescript".to_string(),
                plugin: None,
                error: last_error,
            }]
        );
        manager.shutdown().await.unwrap();
        reset_lsp_manager_for_testing();
    }

    /// CC `:102`, `:138`: in remote mode the mount does not poll, so a failed
    /// initialization goes unreported.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_mode_does_not_poll_like_official() {
        struct RemoteMode;
        impl Drop for RemoteMode {
            fn drop(&mut self) {
                crate::bootstrap::state::set_is_remote_mode(false);
            }
        }
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        reset_lsp_manager_for_testing();
        failing_manager();
        wait_for_initialization().await;
        let _remote = RemoteMode;
        crate::bootstrap::state::set_is_remote_mode(true);

        let store = AppStore::new(AppState::default(), None);
        let text = first_frame(store.clone(), "the mount effects", |text| {
            text.contains("mounted=true")
        })
        .await;
        assert_eq!(text, "mounted=true errors=0");
        reset_lsp_manager_for_testing();
    }
}
