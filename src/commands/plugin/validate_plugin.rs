//! Maps to: CC `commands/plugin/ValidatePlugin.tsx`.
use crate::utils::plugins::validate_plugin::validate_manifest;
use iocraft::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

#[derive(Default, Props)]
pub struct ValidatePluginProps {
    pub path: Option<String>,
    pub on_complete: Handler<Option<String>>,
}

/// Maps to: CC `ValidatePlugin.tsx:17-94#runValidation` (nested effect body).
async fn run_validation(
    path: Option<String>,
    exit_code: Arc<AtomicI32>,
    on_complete: Handler<Option<String>>,
    #[cfg(test)] fixture: Option<ValidateManifestFixture>,
) {
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        on_complete(Some(
            concat!(
                "Usage: /plugin validate <path>\n\n",
                "Validate a plugin or marketplace manifest file or directory.\n\n",
                "Examples:\n",
                "  /plugin validate .claude-plugin/plugin.json\n",
                "  /plugin validate /path/to/plugin-directory\n",
                "  /plugin validate .\n\n",
                "When given a directory, automatically validates .claude-plugin/marketplace.json\n",
                "or .claude-plugin/plugin.json (prefers marketplace if both exist).\n\n",
                "Or from the command line:\n",
                "  claude plugin validate <path>"
            )
            .to_string(),
        ));
        return;
    };
    let figures = crate::constants::figures::figures();
    #[cfg(test)]
    let result = match fixture {
        Some(fixture) => (fixture.0)(path).await,
        None => validate_manifest(&path).await,
    };
    #[cfg(not(test))]
    let result = validate_manifest(&path).await;
    match result {
        Ok(result) => {
            let file_type = result.file_type.as_str();
            let mut output = format!("Validating {file_type} manifest: {}\n\n", result.file_path);
            if !result.errors.is_empty() {
                output += &format!(
                    "{} Found {} {}:\n\n",
                    figures.cross,
                    result.errors.len(),
                    crate::utils::string_utils::plural(result.errors.len(), "error", None)
                );
                for error in &result.errors {
                    output += &format!("  {} {}: {}\n", figures.pointer, error.path, error.message);
                }
                output.push('\n');
            }
            if !result.warnings.is_empty() {
                output += &format!(
                    "{} Found {} {}:\n\n",
                    figures.warning,
                    result.warnings.len(),
                    crate::utils::string_utils::plural(result.warnings.len(), "warning", None)
                );
                for warning in &result.warnings {
                    output += &format!(
                        "  {} {}: {}\n",
                        figures.pointer, warning.path, warning.message
                    );
                }
                output.push('\n');
            }
            if result.success {
                output += &format!(
                    "{} Validation passed{}\n",
                    figures.tick,
                    if result.warnings.is_empty() {
                        ""
                    } else {
                        " with warnings"
                    }
                );
                exit_code.store(0, Ordering::SeqCst);
            } else {
                output += &format!("{} Validation failed\n", figures.cross);
                exit_code.store(1, Ordering::SeqCst);
            }
            on_complete(Some(output));
        }
        Err(error) => {
            exit_code.store(2, Ordering::SeqCst);
            let message = error.to_string();
            crate::utils::log::log_error(crate::utils::log::LogError::new(message.clone()));
            on_complete(Some(format!(
                "{} Unexpected error during validation: {message}",
                figures.cross
            )));
        }
    }
}

/// Maps to: CC `ValidatePlugin.tsx:15-103#ValidatePlugin`.
#[component]
pub fn ValidatePlugin(
    props: &mut ValidatePluginProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Main publishes its existing process-exit carrier. Validation sets the
    // eventual status; it never calls process::exit while the TUI is running.
    let exit_code = hooks.use_context::<Arc<AtomicI32>>().clone();
    let path = props.path.clone();
    let on_complete = props.on_complete.clone();
    // Handler's owned Fn identity is stable across clones, as is a React
    // callback reference. There is no second callback/validation cache.
    let callback_identity = (&*on_complete as *const dyn Fn(Option<String>)) as *const () as usize;
    let dependencies = (path.clone(), callback_identity);
    #[cfg(test)]
    let fixture = hooks
        .try_use_context::<ValidateManifestFixture>()
        .map(|value| value.clone());
    hooks.use_effect(
        move || {
            crate::utils::process_runtime::runtime_handle_for_detached_work()
                .expect("validation requires the initialized process runtime")
                .spawn(run_validation(
                    path,
                    exit_code,
                    on_complete,
                    #[cfg(test)]
                    fixture,
                ));
        },
        dependencies,
    );
    element! { View(flex_direction: FlexDirection::Column) { Text(content: "Running validation...") } }
}

/// Test-only imported validateManifest boundary; component/effect/formatter are real.
#[cfg(test)]
#[derive(Clone)]
struct ValidateManifestFixture(
    Arc<
        dyn Fn(
                String,
            ) -> futures::future::BoxFuture<
                'static,
                anyhow::Result<crate::utils::plugins::validate_plugin::ValidationResult>,
            > + Send
            + Sync,
    >,
);

#[cfg(test)]
mod tests {
    use super::*;

    fn successful_result() -> crate::utils::plugins::validate_plugin::ValidationResult {
        crate::utils::plugins::validate_plugin::ValidationResult {
            success: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            file_path: "/fixture/plugin.json".into(),
            file_type: crate::utils::plugins::validate_plugin::ValidationFileType::Plugin,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_parent_ignores_escape_and_validation_completes_after_unmount() {
        use futures::StreamExt;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let (release, pending) = tokio::sync::oneshot::channel();
        let pending = Arc::new(std::sync::Mutex::new(Some(pending)));
        let (started, starting) = async_channel::bounded(1);
        let fixture = ValidateManifestFixture(Arc::new(move |_| {
            let pending = pending
                .lock()
                .unwrap()
                .take()
                .expect("one effect per callback/path");
            let started = started.clone();
            Box::pin(async move {
                started.send(()).await.unwrap();
                pending.await.unwrap()
            })
        }));
        let exit_code = Arc::new(AtomicI32::new(9));
        let (complete, completed) = async_channel::bounded(1);
        let code = exit_code.clone();
        let callback = Handler::from(move |result| {
            complete
                .try_send((code.load(Ordering::SeqCst), result))
                .unwrap();
        });
        {
            let runtime =
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings();
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            // The key count below the view is the render barrier for Esc:
            // the frame showing it counted also draws whatever Esc did.
            let mut app = element! {
                ContextProvider(value: Context::owned(exit_code.clone())) {
                    ContextProvider(value: Context::owned(fixture)) {
                        ContextProvider(value: Context::owned(store)) {
                            ContextProvider(value: Context::owned(runtime)) {
                                View(flex_direction: FlexDirection::Column, width: 100pct) {
                                    View(width: 100pct) {
                                        FocusScope(handle_keys: false) {
                                            super::super::plugin_settings::PluginSettings(args: Some("validate pending".to_string()), on_complete: callback)
                                        }
                                    }
                                    crate::utils::test_render::KeyCountEcho
                                }
                            }
                        }
                    }
                }
            };
            let (keys, events) = async_channel::unbounded();
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(80, 5),
            ));
            let first = frames.next().await.unwrap();
            assert!(first.to_string().contains("Running validation..."));
            // A validation that never starts leaves the test to the harness
            // timeout.
            eprintln!("validate plugin: waiting for the validation to start");
            starting.recv().await.unwrap();
            keys.send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Esc,
            )))
            .await
            .unwrap();
            eprintln!("validate plugin: waiting for the frame showing Esc handled");
            let after_escape = loop {
                let frame = frames.next().await.unwrap().to_string();
                if frame.contains("keys=1 ") {
                    break frame;
                }
            };
            assert!(
                after_escape.contains("Running validation..."),
                "{after_escape}"
            );
            assert!(completed.try_recv().is_err());
            assert_eq!(exit_code.load(Ordering::SeqCst), 9);
            drop(frames);
            drop(app);
            drop(keys);
        }
        release.send(Ok(successful_result())).unwrap();
        eprintln!("validate plugin: waiting for the late completion");
        let (code, output) = completed.recv().await.unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            output.as_deref(),
            Some("Validating plugin manifest: /fixture/plugin.json\n\n✔ Validation passed\n")
        );
    }
}
