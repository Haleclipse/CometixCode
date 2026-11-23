//! Maps to: CC `commands/fast/fast.tsx#FastModePicker`.
//!
//! The picker applies the choice itself (`applyFastMode`) and reports it
//! through the command's onDone, as CC's does.

use crate::components::design_system::dialog::Dialog;
use crate::components::fast_icon::FastIcon;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::state::store::AppStore;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::fast_mode::{
    FAST_MODE_MODEL_DISPLAY, clear_fast_mode_cooldown, get_fast_mode_model,
    is_fast_mode_supported_by_model,
};
use iocraft::prelude::*;

/// Maps to: CC `fast.tsx:35-58` `applyFastMode`.
fn apply_fast_mode(enable: bool, store: &AppStore) {
    clear_fast_mode_cooldown();
    // `fastMode: enable ? true : undefined`; the settings adapter carries JS
    // `undefined` as `null`.
    let _ = crate::utils::settings::update_settings_for_source(
        crate::utils::settings::SettingSource::User,
        &serde_json::Map::from_iter([(
            "fastMode".to_string(),
            if enable {
                serde_json::Value::Bool(true)
            } else {
                serde_json::Value::Null
            },
        )]),
    );
    store.replace_with(|state| {
        // Only switch model if current model doesn't support fast mode.
        if enable && !is_fast_mode_supported_by_model(state.main_loop_model.as_deref()) {
            state.main_loop_model = Some(get_fast_mode_model());
            state.main_loop_model_for_session = None;
        }
        state.fast_mode = enable;
    });
}

/// Maps to: CC `fast.tsx:197-225` `handleFastModeShortcut(enable,
/// getAppState, setAppState)`, the `/fast on` / `/fast off` path of `call`
/// (`:241-250`), which hands it the context's pair.
pub fn handle_fast_mode_shortcut(
    enable: bool,
    get_app_state: impl FnOnce() -> std::sync::Arc<crate::state::app_state_store::AppState>,
    set_app_state: &AppStore,
) -> String {
    if let Some(reason) = crate::utils::fast_mode::get_fast_mode_unavailable_reason() {
        return format!("Fast mode unavailable: {reason}");
    }
    let main_loop_model = get_app_state().main_loop_model.clone();
    apply_fast_mode(enable, set_app_state);
    if enable {
        // CC `getFastIconString(true)` resolves the theme from the global
        // config (`FastIcon.tsx:28`), outside any React tree.
        let fast_icon = crate::components::fast_icon::get_fast_icon_string(
            true,
            false,
            crate::utils::theme::get_theme(
                crate::components::design_system::theme_provider::initial_theme_name(),
            ),
        );
        let model_updated = if is_fast_mode_supported_by_model(main_loop_model.as_deref()) {
            String::new()
        } else {
            format!(" · model set to {FAST_MODE_MODEL_DISPLAY}")
        };
        let pricing = crate::utils::model_cost::format_model_pricing(
            crate::utils::model_cost::get_opus_46_cost_tier(true),
        );
        format!("{fast_icon} Fast mode ON{model_updated} · {pricing}")
    } else {
        "Fast mode OFF".to_string()
    }
}

#[derive(Default, Props)]
pub struct FastModePickerProps<'a> {
    pub unavailable_reason: Option<String>,
    /// Maps to: CC `FastModePicker` `onDone`: a confirm's result (`fast.tsx:92`,
    /// `:95`, default display) or a cancel (`:105`, `:111`, system).
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

#[component]
pub fn FastModePicker<'a>(
    props: &mut FastModePickerProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let model =
        crate::state::app_state::use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            state.main_loop_model.clone()
        })
        .flatten();
    let current_fast_mode =
        crate::state::app_state::use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            state.fast_mode
        })
        .unwrap_or(false);
    // CC `:71` `initialFastMode` is the live AppState value; only the toggle
    // is seeded from it once (`:73`).
    let initial_fast_mode = current_fast_mode;
    let store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    let mut enabled = hooks.use_state(move || current_fast_mode);
    // The keys report from the keybinding handlers; `handleConfirm` /
    // `handleCancel` run on the next render, where the props' onDone is.
    let mut confirmed = hooks.use_state(|| Option::<bool>::None);
    let mut cancelled = hooks.use_state(|| false);
    // CC reads the reason once, in `call` (`fast.tsx:252`) or PromptInput's
    // `useMemo` (`PromptInput.tsx:2700-2710`); the mount sites here compute
    // it every render, so the first one stands.
    let unavailable_reason = hooks.use_state({
        let reason = props.unavailable_reason.clone();
        move || reason
    });
    let unavailable_reason = unavailable_reason.read().clone();
    let unavailable = unavailable_reason.is_some();
    // CC `:74-75`: the runtime state's cooldown dims the title's bolt.
    let is_cooldown = crate::utils::fast_mode::is_fast_mode_cooldown();
    let pricing = crate::utils::model_cost::format_model_pricing(
        crate::utils::model_cost::get_opus_46_cost_tier(true),
    );
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    for action in [
        "confirm:nextField",
        "confirm:next",
        "confirm:previous",
        "confirm:cycleMode",
        "confirm:toggle",
    ] {
        use_keybinding(
            &mut hooks,
            runtime.clone(),
            action,
            ContextName::Confirmation,
            move || !unavailable,
            move || {
                enabled.set(!enabled.get());
                true
            },
        );
    }
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:yes",
        ContextName::Confirmation,
        move || !unavailable,
        move || {
            confirmed.set(Some(enabled.get()));
            true
        },
    );
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `getFastIconString()` colors the bolt with the `fastMode` key.
    let fast_icon = || crate::components::fast_icon::get_fast_icon_string(true, false, &theme);
    // CC `handleConfirm` (`fast.tsx:79-97`).
    let handle_confirm = |enable: bool| {
        if let Some(store) = store.as_ref() {
            apply_fast_mode(enable, store);
        }
        let result = if enable {
            let model_updated = if is_fast_mode_supported_by_model(model.as_deref()) {
                String::new()
            } else {
                format!(" · model set to {FAST_MODE_MODEL_DISPLAY}")
            };
            format!("{} Fast mode ON{model_updated} · {pricing}", fast_icon())
        } else {
            "Fast mode OFF".to_string()
        };
        LocalCommandUiDone {
            result: Some(result),
            ..Default::default()
        }
    };
    // CC `handleCancel` (`:99-112`).
    let handle_cancel = || {
        let result = if unavailable {
            // Ensure fast mode is off if the org has disabled it.
            if initial_fast_mode && let Some(store) = store.as_ref() {
                apply_fast_mode(false, store);
            }
            "Fast mode OFF".to_string()
        } else if initial_fast_mode {
            format!("{} Kept Fast mode ON", fast_icon())
        } else {
            "Kept Fast mode OFF".to_string()
        };
        LocalCommandUiDone {
            result: Some(result),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        }
    };
    if let Some(enable) = confirmed.get() {
        confirmed.set(None);
        (props.on_done)(handle_confirm(enable));
    }
    if cancelled.get() {
        cancelled.set(false);
        (props.on_done)(handle_cancel());
    }
    let input_guide = if unavailable {
        "Esc to cancel".to_string()
    } else {
        "Tab to toggle · Enter to confirm · Esc to cancel".to_string()
    };
    element! {
        Dialog(
            title_children: vec![element! {
                View(flex_direction: FlexDirection::Row) {
                    FastIcon(cooldown: is_cooldown)
                    Text(content: " Fast mode (research preview)".to_string(), weight: Weight::Bold)
                }
            }.into_any()],
            subtitle: Some(format!(
            "High-speed mode for {}. Billed as extra usage at a premium rate. Separate rate limits apply.",
            crate::utils::fast_mode::FAST_MODE_MODEL_DISPLAY,
        )),
            color: Some(theme.fast_mode),
            input_guide: Some(input_guide),
            on_cancel: move |_| cancelled.set(true),
        ) {
            #(if let Some(reason) = unavailable_reason.clone() {
                element! { View(margin_left: 2u32) { Text(content: reason, color: theme.error) } }.into_any()
            } else {
                // CC `:159-170`: the state, padded to three cells, then the
                // dim pricing.
                element! {
                    View(flex_direction: FlexDirection::Row, column_gap: 2u32, margin_left: 2u32) {
                        Text(content: "Fast mode".to_string(), weight: Weight::Bold)
                        Text(
                            content: if enabled.get() { "ON " } else { "OFF" }.to_string(),
                            color: if enabled.get() { theme.fast_mode } else { theme.text },
                            weight: if enabled.get() { Weight::Bold } else { Weight::Normal },
                        )
                        Text(content: pricing.clone(), dim: true)
                    }
                }.into_any()
            })
            View(flex_direction: FlexDirection::Row) {
                Text(content: "Learn more: ".to_string(), dim: true)
                Link(url: "https://code.claude.com/docs/en/fast-mode".to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives the picker with `steps` (each key waits for a frame showing its
    /// needle) and returns the onDone it reports, with the store it wrote to.
    fn drive_picker(steps: Vec<(&'static str, KeyCode)>) -> (Option<LocalCommandUiDone>, AppStore) {
        use futures::StreamExt;
        use futures::future::{Either, select};
        // A model without fast mode on either audience, so a confirm takes
        // the model-switch branch.
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.main_loop_model = Some("sonnet".to_string());
        let store = AppStore::new(initial, None);
        let (done_tx, done_rx) = async_channel::unbounded::<LocalCommandUiDone>();
        let (keys, events) = async_channel::unbounded();
        let mut steps = std::collections::VecDeque::from(steps);
        let done = futures::executor::block_on(async {
            let mut app = element! {
                ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                    ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                        ContextProvider(value: Context::owned(store.clone())) {
                            FastModePicker(on_done: move |done| done_tx.try_send(done).expect("done channel open"))
                        }
                    }
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(110, 20),
            ));
            loop {
                match select(render_loop.next(), Box::pin(done_rx.recv())).await {
                    Either::Right((done, _)) => break done.ok(),
                    Either::Left((None, _)) => break None,
                    Either::Left((Some(canvas), _)) => {
                        let text = canvas.to_string();
                        if steps
                            .front()
                            .is_some_and(|(needle, _)| text.contains(needle))
                        {
                            let (_, code) = steps.pop_front().expect("front step");
                            keys.try_send(TerminalEvent::Key(KeyEvent::new(
                                KeyEventKind::Press,
                                code,
                            )))
                            .expect("event channel open");
                        }
                    }
                }
            }
        });
        assert!(steps.is_empty(), "every step ran: {steps:?}");
        (done, store)
    }

    #[test]
    fn fast_mode_picker_confirm_applies_and_reports_the_default_display() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        // `applyFastMode` persists `fastMode` to userSettings.
        let config_home =
            std::env::temp_dir().join(format!("cometix-fast-picker-{}", uuid::Uuid::new_v4()));
        let _config = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let (done, store) = drive_picker(vec![
            ("Fast mode  OFF", KeyCode::Tab),
            ("Fast mode  ON", KeyCode::Enter),
        ]);
        let _ = std::fs::remove_dir_all(&config_home);
        let done = done.expect("onDone");
        // CC `fast.tsx:88-92`: the seeded model lacks fast mode, so the
        // confirm switches it and says so.
        let result = done.result.expect("result");
        assert!(
            result.ends_with(&format!(
                " Fast mode ON · model set to {FAST_MODE_MODEL_DISPLAY} · {}",
                crate::utils::model_cost::format_model_pricing(
                    crate::utils::model_cost::get_opus_46_cost_tier(true)
                )
            )),
            "{result}"
        );
        assert_eq!(done.display, None);
        let state = store.get();
        assert!(state.fast_mode);
        assert_eq!(state.main_loop_model, Some(get_fast_mode_model()));
    }

    #[test]
    fn fast_mode_shortcut_matches_official_on_off_and_unavailable() {
        // CC `fast.tsx:197-225`.
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let config_home =
            std::env::temp_dir().join(format!("cometix-fast-shortcut-{}", uuid::Uuid::new_v4()));
        let _config = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        chalk::set_stdout_level(0);
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.main_loop_model = Some("sonnet".to_string());
        let store = AppStore::new(initial, None);
        let on = handle_fast_mode_shortcut(true, || store.get(), &store);
        match crate::utils::fast_mode::get_fast_mode_unavailable_reason() {
            Some(reason) => {
                assert_eq!(on, format!("Fast mode unavailable: {reason}"));
                assert!(!store.get().fast_mode, "nothing applied");
            }
            None => {
                assert_eq!(
                    on,
                    format!(
                        "{} Fast mode ON · model set to {FAST_MODE_MODEL_DISPLAY} · {}",
                        crate::constants::figures::LIGHTNING_BOLT,
                        crate::utils::model_cost::format_model_pricing(
                            crate::utils::model_cost::get_opus_46_cost_tier(true)
                        )
                    )
                );
                assert!(store.get().fast_mode);
                assert_eq!(
                    handle_fast_mode_shortcut(false, || store.get(), &store),
                    "Fast mode OFF"
                );
                assert!(!store.get().fast_mode);
            }
        }
        let _ = std::fs::remove_dir_all(&config_home);
    }

    #[test]
    fn fast_mode_picker_cancel_reports_the_system_display() {
        let (done, store) = drive_picker(vec![("Fast mode  OFF", KeyCode::Esc)]);
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some("Kept Fast mode OFF".to_string()),
                display: Some(CommandResultDisplay::System),
                ..Default::default()
            })
        );
        assert!(!store.get().fast_mode);
    }

    #[test]
    fn fast_mode_picker_renders_official_external_copy() {
        let text = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                FastModePicker()
            }
        }
        .render(Some(100))
        .to_string();
        assert!(
            text.contains("Fast mode (research preview)"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Fast mode  OFF"), "canvas=\n{text}");
        assert!(
            text.contains("High-speed mode for Opus 4.6"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Tab to toggle"), "canvas=\n{text}");
    }
}
