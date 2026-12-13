//! `/model` local command UI.
//! Maps to official `src/commands/model/model.tsx`:30-337.
//!
//! [`ModelPicker`] owns options, effort cycling, and keys, and writes only the
//! effort. This wrapper passes `initial` / `sessionModel` /
//! `showFastModeNotice` from AppState and owns the official `handleSelect` /
//! `handleCancel`: the `mainLoopModel` and `fastMode` writes and the copy.

#[cfg(test)]
use crate::components::model_picker::displayed_effort;
use crate::components::model_picker::{ModelEffortLevel, ModelPicker};
use crate::state::app_state::use_app_state_maybe_outside_of_provider;
use crate::state::store::AppStore;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::extra_usage::is_billed_as_extra_usage;
use crate::utils::fast_mode::{
    clear_fast_mode_cooldown, is_fast_mode_available, is_fast_mode_enabled,
    is_fast_mode_supported_by_model,
};
use crate::utils::model::model::{
    get_default_main_loop_model_setting, get_main_loop_model, is_opus_1m_merge_enabled,
    render_default_model_setting, render_model_name,
};
use iocraft::prelude::*;

/// Maps to: CC `commands/model/index.ts:8-10` `get description()`.
pub fn description() -> String {
    format!(
        "Set the AI model for Claude Code (currently {})",
        render_model_name(&get_main_loop_model())
    )
}

/// Maps to: CC `commands/model/model.tsx:332-337` `renderModelLabel`.
pub fn render_model_label(model: Option<&str>) -> String {
    let rendered =
        render_default_model_setting(model.unwrap_or(&get_default_main_loop_model_setting()));
    match model {
        None => format!("{rendered} (default)"),
        Some(_) => rendered,
    }
}

/// What CC `model.tsx:305-330` `call` does with its args.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelCall {
    /// `ShowModelAndClose` (:296/:300, default display) or the help
    /// (:315, system): an onDone `call` already decided.
    Done(LocalCommandUiDone),
    /// `SetModelAndClose` (:136-253): [`SetModelAndClose`] is mounted and
    /// runs [`handle_model_change`]; `None` is `default`.
    SetModel(Option<String>),
    /// `ModelPickerWrapper`.
    Picker,
}

/// Maps to: CC `model.tsx:305-330` `call`.
pub fn call(args: &str, state: Option<&crate::state::app_state_store::AppState>) -> ModelCall {
    use crate::constants::xml::{COMMON_HELP_ARGS, COMMON_INFO_ARGS};
    use crate::utils::string_utils::JsTrim;
    let args = args.js_trim();
    if COMMON_INFO_ARGS.contains(&args) {
        return ModelCall::Done(show_model_and_close(state));
    }
    if COMMON_HELP_ARGS.contains(&args) {
        return ModelCall::Done(LocalCommandUiDone {
            result: Some(
                "Run /model to open the model selection menu, or /model [modelName] to set the model."
                    .to_string(),
            ),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        });
    }
    if !args.is_empty() {
        return ModelCall::SetModel((args != "default").then(|| args.to_string()));
    }
    ModelCall::Picker
}

/// Maps to: CC `model.tsx:283-304` `ShowModelAndClose`.
fn show_model_and_close(
    state: Option<&crate::state::app_state_store::AppState>,
) -> LocalCommandUiDone {
    let main_loop_model = state.and_then(|state| state.main_loop_model.as_deref());
    let display_model = render_model_label(main_loop_model);
    let effort_info = state
        .and_then(|state| state.effort_value.as_ref())
        .map(|effort| format!(" (effort: {})", effort.as_str()))
        .unwrap_or_default();
    // `if (mainLoopModelForSession)`: an empty string is falsy.
    let session_model = state
        .and_then(|state| state.main_loop_model_for_session.as_deref())
        .filter(|model| !model.is_empty());
    let result = match session_model {
        Some(session_model) => format!(
            "Current model: {} (session override from plan mode)\nBase model: {display_model}{effort_info}",
            chalk::Chalk::new()
                .bold()
                .apply(&render_model_label(Some(session_model)))
        ),
        None => format!("Current model: {display_model}{effort_info}"),
    };
    LocalCommandUiDone {
        result: Some(result),
        ..Default::default()
    }
}

/// Maps to: CC `model.tsx:257-261` `isKnownAlias`.
fn is_known_alias(model: &str) -> bool {
    use crate::utils::string_utils::JsTrim;
    crate::utils::model::aliases::is_model_alias(model.to_lowercase().js_trim())
}

/// Maps to: CC `model.tsx:263-271` `isOpus1mUnavailable`.
fn is_opus_1m_unavailable(model: &str) -> bool {
    let model = model.to_lowercase();
    !crate::utils::model::check_1m_access::check_opus_1m_access()
        && !is_opus_1m_merge_enabled()
        && model.contains("opus")
        && model.contains("[1m]")
}

/// Maps to: CC `model.tsx:273-281` `isSonnet1mUnavailable`.
fn is_sonnet_1m_unavailable(model: &str) -> bool {
    let model = model.to_lowercase();
    !crate::utils::model::check_1m_access::check_sonnet_1m_access()
        && (model.contains("sonnet[1m]") || model.contains("sonnet-4-6[1m]"))
}

#[derive(Default, Props)]
pub struct SetModelAndCloseProps<'a> {
    /// The model to set; `None` is `default` (`model.tsx:148`).
    pub model: Option<String>,
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `model.tsx:136-253` `SetModelAndClose`. It renders nothing; its
/// effect runs [`handle_model_change`] once and ends in the command's onDone,
/// so the panel stays the local command UI (prompt and queue held) while
/// `validateModel` is in flight.
#[component]
pub fn SetModelAndClose<'a>(
    props: &mut SetModelAndCloseProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:146`: the effect reads the mount render's `isFastMode` (it is not
    // among the effect's dependencies, `:252`).
    let is_fast_mode = use_app_state_maybe_outside_of_provider(&mut hooks, |state| state.fast_mode)
        .unwrap_or(false);
    let store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    let mut done = hooks.use_state(|| None::<LocalCommandUiDone>);
    hooks.use_future({
        let model = props.model.clone();
        async move {
            if let Some(store) = store {
                let result = handle_model_change(model, is_fast_mode, &store).await;
                done.set(Some(result));
            }
        }
    });
    let finished = { done.read().clone() };
    if let Some(result) = finished {
        done.set(None);
        (props.on_done)(result);
    }
    element! { View }
}

/// Maps to: CC `model.tsx:151-207` `SetModelAndClose`'s `handleModelChange`,
/// run against the AppState the component read (`isFastMode`, :146) and
/// writes (`setModel`, :209-249).
pub async fn handle_model_change(
    model: Option<String>,
    is_fast_mode: bool,
    store: &AppStore,
) -> LocalCommandUiDone {
    let system = |text: String| LocalCommandUiDone {
        result: Some(text),
        display: Some(CommandResultDisplay::System),
        ..Default::default()
    };
    if let Some(model) = model.as_deref() {
        if !crate::utils::model::model_allowlist::is_model_allowed(model) {
            return system(format!(
                "Model '{model}' is not available. Your organization restricts model selection."
            ));
        }
        // @[MODEL LAUNCH]: Update check for 1M access.
        if is_opus_1m_unavailable(model) {
            return system("Opus 4.6 with 1M context is not available for your account. Learn more: https://code.claude.com/docs/en/model-config#extended-context-with-1m".to_string());
        }
        if is_sonnet_1m_unavailable(model) {
            return system("Sonnet 4.6 with 1M context is not available for your account. Learn more: https://code.claude.com/docs/en/model-config#extended-context-with-1m".to_string());
        }
        // Skip validation for known aliases - they're predefined and should
        // work. Custom models are case-sensitive, so validate as typed.
        if !is_known_alias(model) {
            // CC `validateModel` never throws (it maps every failure to
            // `{ valid: false, error }`), so `:202-206`'s catch is unreachable.
            if let Err(error) = crate::utils::model::validate_model::validate_model(model).await {
                return system(if error.is_empty() {
                    format!("Model '{model}' not found")
                } else {
                    error
                });
            }
        }
    }
    set_model(model, is_fast_mode, store)
}

/// Maps to: CC `model.tsx:209-249` `setModel` (inside `SetModelAndClose`).
/// Unlike the picker's `handleSelect` (:57-117), the `Fast mode ON` suffix
/// does not check `isFastModeAvailable()`.
fn set_model(model: Option<String>, is_fast_mode: bool, store: &AppStore) -> LocalCommandUiDone {
    store.replace_with(|state| {
        state.main_loop_model = model.clone();
        state.main_loop_model_for_session = None;
    });
    let mut message = format!(
        "Set model to {}",
        chalk::Chalk::new()
            .bold()
            .apply(&render_model_label(model.as_deref()))
    );
    let mut was_fast_mode_toggled_on = None;
    if is_fast_mode_enabled() {
        clear_fast_mode_cooldown();
        if !is_fast_mode_supported_by_model(model.as_deref()) && is_fast_mode {
            store.replace_with(|state| state.fast_mode = false);
            was_fast_mode_toggled_on = Some(false);
            // Do not update fast mode in settings since this is an automatic
            // downgrade.
        } else if is_fast_mode_supported_by_model(model.as_deref()) && is_fast_mode {
            message.push_str(" · Fast mode ON");
            was_fast_mode_toggled_on = Some(true);
        }
    }
    if is_billed_as_extra_usage(
        model.as_deref(),
        was_fast_mode_toggled_on == Some(true),
        is_opus_1m_merge_enabled(),
    ) {
        message.push_str(" · Billed as extra usage");
    }
    if was_fast_mode_toggled_on == Some(false) {
        // Fast mode was toggled off, show suffix after extra usage billing.
        message.push_str(" · Fast mode OFF");
    }
    LocalCommandUiDone {
        result: Some(message),
        ..Default::default()
    }
}

#[derive(Default, Props)]
pub struct ModelPickerWrapperProps<'a> {
    /// Maps to: CC `ModelPickerWrapper` `onDone`: the selection's message
    /// (`model.tsx:116`, default display) or the cancel (`:52`, system).
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `model.tsx:33-134` `ModelPickerWrapper`.
#[component]
pub fn ModelPickerWrapper<'a>(
    props: &mut ModelPickerWrapperProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let main_loop_model =
        use_app_state_maybe_outside_of_provider(&mut hooks, |state| state.main_loop_model.clone())
            .flatten();
    let main_loop_model_for_session =
        use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            state.main_loop_model_for_session.clone()
        })
        .flatten();
    let is_fast_mode = use_app_state_maybe_outside_of_provider(&mut hooks, |state| state.fast_mode)
        .unwrap_or(false);
    let show_fast_mode_notice = is_fast_mode_enabled()
        && is_fast_mode
        && is_fast_mode_supported_by_model(main_loop_model.as_deref())
        && is_fast_mode_available();
    let store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    let mut pending_output =
        hooks.use_state(|| Option::<crate::types::command::LocalCommandUiDone>::None);

    let selected = { pending_output.read().clone() };
    if let Some(output) = selected {
        pending_output.set(None);
        (props.on_done)(output);
    }

    let bold = |text: &str| chalk::Chalk::new().bold().apply(text);

    // Maps to: CC `model.tsx:46-55` `handleCancel`.
    let handle_cancel = {
        let main_loop_model = main_loop_model.clone();
        move |()| {
            crate::services::analytics::log_event(
                "tengu_model_command_menu",
                serde_json::json!({"action": "cancel"}),
            );
            let display_model = render_model_label(main_loop_model.as_deref());
            pending_output.set(Some(LocalCommandUiDone {
                result: Some(format!("Kept model as {}", bold(&display_model))),
                display: Some(CommandResultDisplay::System),
                ..Default::default()
            }));
        }
    };

    // Maps to: CC `model.tsx:57-117` `handleSelect`.
    let from_model = main_loop_model.clone();
    let handle_select = move |(model, effort): (Option<String>, Option<ModelEffortLevel>)| {
        crate::services::analytics::log_event(
            "tengu_model_command_menu",
            serde_json::json!({"action": model, "from_model": from_model, "to_model": model}),
        );
        if let Some(store) = store.as_ref() {
            store.replace_with(|state| {
                state.main_loop_model = model.clone();
                state.main_loop_model_for_session = None;
            });
        }

        let mut message = format!(
            "Set model to {}",
            bold(&render_model_label(model.as_deref()))
        );
        if let Some(effort) = effort {
            message.push_str(&format!(" with {} effort", bold(effort.label())));
        }

        // Turn off fast mode if switching to unsupported model.
        let mut was_fast_mode_toggled_on = None;
        if is_fast_mode_enabled() {
            clear_fast_mode_cooldown();
            if !is_fast_mode_supported_by_model(model.as_deref()) && is_fast_mode {
                if let Some(store) = store.as_ref() {
                    store.replace_with(|state| state.fast_mode = false);
                }
                was_fast_mode_toggled_on = Some(false);
                // Do not update fast mode in settings since this is an
                // automatic downgrade.
            } else if is_fast_mode_supported_by_model(model.as_deref())
                && is_fast_mode_available()
                && is_fast_mode
            {
                message.push_str(" · Fast mode ON");
                was_fast_mode_toggled_on = Some(true);
            }
        }

        if is_billed_as_extra_usage(
            model.as_deref(),
            was_fast_mode_toggled_on == Some(true),
            is_opus_1m_merge_enabled(),
        ) {
            message.push_str(" · Billed as extra usage");
        }

        if was_fast_mode_toggled_on == Some(false) {
            // Fast mode was toggled off, show suffix after extra usage billing.
            message.push_str(" · Fast mode OFF");
        }

        pending_output.set(Some(LocalCommandUiDone {
            result: Some(message),
            ..Default::default()
        }));
    };

    element! {
        ModelPicker(
            initial: main_loop_model,
            session_model: main_loop_model_for_session,
            on_select: handle_select,
            on_cancel: handle_cancel,
            is_standalone_command: true,
            show_fast_mode_notice: show_fast_mode_notice,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::model_picker::{cycle_effort, model_picker_options};
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, IsolatedModelOptions, audience_tests};
    use crate::utils::theme;
    use futures::StreamExt;

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn canvas_lines(canvas: &Canvas) -> Vec<String> {
        (0..canvas.height())
            .map(|y| {
                let mut line = String::new();
                for x in 0..canvas.width() {
                    if let Some(text) = canvas.cell(x, y).and_then(|cell| cell.text()) {
                        line.push_str(text);
                    } else {
                        line.push(' ');
                    }
                }
                line.trim_end().to_string()
            })
            .collect()
    }

    fn find_text_cell(canvas: &Canvas, needle: &str) -> Option<(usize, usize)> {
        canvas_lines(canvas)
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.find(needle).map(|column| (column, row)))
    }

    /// The footer, drawn once the picker has its terminal width.
    const READY: &str = "Enter to confirm · Esc to exit";

    /// [`render_model_canvas_with`] outside any AppState provider.
    fn render_model_canvas_after(
        steps: Vec<(String, TerminalEvent)>,
    ) -> (Canvas, Vec<LocalCommandUiDone>) {
        render_model_canvas_with(None, steps)
    }

    /// Mounts the wrapper, over `store` when given, and plays `steps`: each
    /// key is sent once a frame shows its needle, so keys apply in order
    /// (iocraft drains each hook's queue in turn; a batch can reorder keys
    /// across hooks). With no steps this is the first frame showing
    /// [`READY`]; otherwise the wrapper runs to its onDone. The completions
    /// are every onDone received by then.
    fn render_model_canvas_with(
        store: Option<AppStore>,
        steps: Vec<(String, TerminalEvent)>,
    ) -> (Canvas, Vec<LocalCommandUiDone>) {
        use futures::future::{Either, select};
        let (done_tx, done_rx) = async_channel::unbounded::<LocalCommandUiDone>();
        let (keys, key_events) = async_channel::unbounded();
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings();

        futures::executor::block_on(async move {
            let wrapper = move || {
                let done_tx = done_tx.clone();
                element! {
                    ModelPickerWrapper(
                        on_done: move |done: LocalCommandUiDone| {
                            done_tx.try_send(done).expect("done channel open");
                        },
                    )
                }
                .into_any()
            };
            let content = match store {
                Some(store) => element! {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(wrapper),
                    )
                }
                .into_any(),
                None => wrapper(),
            };
            let mut app = element! {
                ContextProvider(value: Context::owned(keybinding_runtime)) {
                    ContextProvider(value: Context::owned(current_theme)) {
                        #(content)
                    }
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(key_events).with_size(110, 32),
            ));
            let mut canvas = Canvas::new(0, 0);
            let shown =
                |canvas: &Canvas, needle: &str| canvas_lines(canvas).join("\n").contains(needle);
            let sends_keys = !steps.is_empty();
            let mut waits: Vec<_> = steps
                .into_iter()
                .map(|(needle, event)| (needle, Some(event)))
                .collect();
            if waits.is_empty() {
                waits.push((READY.to_string(), None));
            }
            for (needle, event) in waits {
                if !shown(&canvas, &needle) {
                    eprintln!("model picker: waiting for a frame showing {needle:?}");
                }
                while !shown(&canvas, &needle) {
                    canvas = render_loop.next().await.expect("the picker ended");
                }
                if let Some(event) = event {
                    keys.try_send(event).expect("event channel open");
                }
            }
            let mut done = Vec::new();
            if sends_keys {
                eprintln!("model picker: waiting for onDone");
                loop {
                    match select(render_loop.next(), Box::pin(done_rx.recv())).await {
                        Either::Right((first, _)) => {
                            done.push(first.expect("done channel open"));
                            break;
                        }
                        Either::Left((None, _)) => panic!("the picker ended without onDone"),
                        Either::Left((Some(next), _)) => canvas = next,
                    }
                }
            }
            // onDone runs during render, so a second call in the same pass is
            // already queued.
            done.extend(std::iter::from_fn(|| done_rx.try_recv().ok()));
            (canvas, done)
        })
    }

    fn render_model_text_after(
        steps: Vec<(String, TerminalEvent)>,
    ) -> (String, Vec<LocalCommandUiDone>) {
        let (canvas, done) = render_model_canvas_after(steps);
        let text = canvas_lines(&canvas).join("\n");
        (text, done)
    }

    /// The option the selection tests pick: Opus 1M is in both audiences'
    /// `getModelOptions` (`modelOptions.ts:272-288`, `:325-341`) and supports
    /// max effort. Its label is `renderModelLabel('opus[1m]')`.
    const TARGET: &str = "opus[1m]";
    const TARGET_LABEL: &str = "Opus 4.6 (1M context)";

    /// Down to [`TARGET`], each key once the pointer has moved (its place in
    /// the list differs between audiences). Returns the steps and the
    /// focused row's needle.
    fn steps_to_target() -> (Vec<(String, TerminalEvent)>, String) {
        let index = model_picker_options(None, false, 120)
            .iter()
            .position(|option| option.value == TARGET)
            .expect("the target model is listed");
        let mut steps = vec![(READY.to_string(), key(KeyCode::Down))];
        for row in 2..=index {
            steps.push((format!("❯ {row}."), key(KeyCode::Down)));
        }
        (steps, format!("❯ {}.", index + 1))
    }

    /// Down to [`TARGET`], then Enter.
    fn select_target() -> Vec<(String, TerminalEvent)> {
        let (mut steps, focused) = steps_to_target();
        steps.push((focused, key(KeyCode::Enter)));
        steps
    }

    /// Down to [`TARGET`], Right to Max effort, then Enter.
    fn select_target_at_max_effort() -> Vec<(String, TerminalEvent)> {
        let (mut steps, focused) = steps_to_target();
        steps.push((focused, key(KeyCode::Right)));
        steps.push((" Max effort".to_string(), key(KeyCode::Enter)));
        steps
    }

    /// CC `model.tsx:52-54`: the cancel is `{ display: 'system' }`.
    fn cancelled(message: String) -> LocalCommandUiDone {
        LocalCommandUiDone {
            result: Some(message),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        }
    }

    /// CC `model.tsx:116` `onDone(message)`: the default display.
    fn selected(message: String) -> LocalCommandUiDone {
        LocalCommandUiDone {
            result: Some(message),
            ..Default::default()
        }
    }

    #[test]
    fn model_picker_wrapper_effort_cycle_matches_modelpicker_keys() {
        let _isolated = IsolatedModelOptions::locked();
        chalk::set_stdout_level(0);
        assert_eq!(
            cycle_effort(ModelEffortLevel::High, KeyCode::Right, "opus"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            cycle_effort(ModelEffortLevel::Xhigh, KeyCode::Right, "opus"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            displayed_effort(ModelEffortLevel::Max, "sonnet"),
            ModelEffortLevel::Max
        );

        // Right from High on Opus 4.6 is Max: CC 2.1.88's EFFORT_LEVELS
        // (`utils/effort.ts:12-17`) has no xhigh, and the port's xhigh is not
        // offered on 4.6.
        let (_, done) = render_model_text_after(select_target_at_max_effort());
        assert_eq!(
            done,
            vec![selected(format!(
                "Set model to {TARGET_LABEL} with max effort"
            ))]
        );
    }

    /// Fast mode on Opus.
    fn fast_opus_store() -> AppStore {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.main_loop_model = Some("opus".to_string());
        initial.main_loop_model_for_session = Some("opusplan".to_string());
        initial.fast_mode = true;
        AppStore::new(initial, None)
    }
}
