//! Maps to: CC `hooks/useGlobalKeybindings.tsx`.
//!
//! The live AppState actions, prompt/transcript screen transitions, transcript
//! expansion/exit actions, and terminal redraw action are registered here
//! rather than being split across PromptInput and REPL.

use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{KeybindingHandlers, use_keybindings};
use crate::state::app_state_store::ExpandedView;
use crate::state::store::AppStore;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `GlobalKeybindingHandlers` for currently owned global actions.
/// `on_enter_transcript` / `on_exit_transcript` are CC's `onEnterTranscript`
/// / `onExitTranscript` (`useGlobalKeybindings.tsx:27-28`), REPL's freeze and
/// unfreeze of the transcript screen.
#[allow(clippy::too_many_arguments)]
pub fn use_global_keybindings(
    hooks: &mut Hooks,
    runtime: Option<KeybindingRuntime>,
    app_store: AppStore,
    mut redraw_generation: State<u64>,
    mut screen: State<crate::screens::repl::Screen>,
    mut show_all_in_transcript: State<bool>,
    on_enter_transcript: Option<Arc<dyn Fn() + Send + Sync>>,
    on_exit_transcript: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let on_exit_transcript_for_exit = on_exit_transcript.clone();
    let store_for_todos = app_store.clone();
    let store_for_transcript = app_store.clone();
    let store_for_brief = app_store.clone();
    let store_for_preview = app_store;
    // CC `:92-96`, `:177`, `:204`: the brief-only view is code only under
    // `feature('KAIROS') || feature('KAIROS_BRIEF')` (the latter on in the
    // production build).
    let brief_feature = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    );
    let mut handlers: KeybindingHandlers = vec![
        (
            "app:toggleTodos".to_string(),
            Box::new(move || {
                store_for_todos.replace_with(|state| {
                    let has_running_teammates = state.tasks.values().any(|task| {
                        crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                            .is_some_and(|task| task.status == "running")
                    });
                    state.expanded_view = if has_running_teammates {
                        match state.expanded_view {
                            ExpandedView::None => ExpandedView::Tasks,
                            ExpandedView::Tasks => ExpandedView::Teammates,
                            ExpandedView::Teammates => ExpandedView::None,
                        }
                    } else if state.expanded_view == ExpandedView::Tasks {
                        ExpandedView::None
                    } else {
                        ExpandedView::Tasks
                    };
                });
                true
            }),
        ),
        (
            "app:toggleTranscript".to_string(),
            // Maps to: CC `useGlobalKeybindings.tsx:98-142`
            // `handleToggleTranscript`.
            Box::new(move || {
                // CC `:99-116`: escape hatch — a brief-only view left stuck on
                // (brief turned off while defaultView=chat persisted) clears
                // first, on the prompt screen only.
                if brief_feature
                    && !crate::tools::brief_tool::is_brief_enabled()
                    && store_for_transcript.get().is_brief_only
                    && screen.get() != crate::screens::repl::Screen::Transcript
                {
                    store_for_transcript.replace_with(|state| {
                        state.is_brief_only = false;
                    });
                    return true;
                }
                let is_entering_transcript =
                    screen.get() != crate::screens::repl::Screen::Transcript;
                screen.set(if is_entering_transcript {
                    crate::screens::repl::Screen::Transcript
                } else {
                    crate::screens::repl::Screen::Prompt
                });
                show_all_in_transcript.set(false);
                let callback = if is_entering_transcript {
                    on_enter_transcript.as_ref()
                } else {
                    on_exit_transcript.as_ref()
                };
                if let Some(callback) = callback {
                    callback();
                }
                true
            }),
        ),
        (
            "app:toggleTeammatePreview".to_string(),
            Box::new(move || {
                store_for_preview.replace_with(|state| {
                    state.show_teammate_message_preview = !state.show_teammate_message_preview;
                });
                true
            }),
        ),
        (
            "app:redraw".to_string(),
            Box::new(move || {
                redraw_generation.set(redraw_generation.get().wrapping_add(1));
                true
            }),
        ),
    ];
    if brief_feature {
        // Maps to: CC `useGlobalKeybindings.tsx:176-195` `handleToggleBrief`,
        // registered at `:204-209`. A display toggle only; turning it off is
        // always allowed, so the key that got you in gets you out.
        handlers.push((
            "app:toggleBrief".to_string(),
            Box::new(move || {
                let is_brief_only = store_for_brief.get().is_brief_only;
                if !crate::tools::brief_tool::is_brief_enabled() && !is_brief_only {
                    return true;
                }
                let next = !is_brief_only;
                crate::services::analytics::log_event(
                    "tengu_brief_mode_toggled",
                    serde_json::json!({
                        "enabled": next,
                        "gated": false,
                        "source": "keybinding",
                    }),
                );
                store_for_brief.replace_with(|state| {
                    state.is_brief_only = next;
                });
                true
            }),
        ));
    }
    use_keybindings(
        hooks,
        runtime.clone(),
        handlers,
        ContextName::Global,
        || true,
    );

    let transcript_handlers: KeybindingHandlers = vec![
        (
            "transcript:toggleShowAll".to_string(),
            Box::new(move || {
                show_all_in_transcript.set(!show_all_in_transcript.get());
                true
            }),
        ),
        (
            "transcript:exit".to_string(),
            // Maps to: CC `useGlobalKeybindings.tsx:154-170`
            // `handleExitTranscript`.
            Box::new(move || {
                screen.set(crate::screens::repl::Screen::Prompt);
                show_all_in_transcript.set(false);
                if let Some(on_exit_transcript) = on_exit_transcript_for_exit.as_ref() {
                    on_exit_transcript();
                }
                true
            }),
        ),
    ];
    use_keybindings(
        hooks,
        runtime.clone(),
        transcript_handlers,
        ContextName::Transcript,
        move || screen.get() == crate::screens::repl::Screen::Transcript,
    );
}

/// Props of CC `GlobalKeybindingHandlers` (`useGlobalKeybindings.tsx:21-31`)
/// that this REPL owns: its `screen` / `showAllInTranscript` states, which
/// double as their setters, the redraw generation `app:redraw` bumps, and
/// `onEnterTranscript` / `onExitTranscript` (`REPL.tsx:5774-5775`).
#[derive(Default, Props)]
pub struct GlobalKeybindingHandlersProps {
    pub redraw_generation: Option<State<u64>>,
    pub screen: Option<State<crate::screens::repl::Screen>>,
    pub show_all_in_transcript: Option<State<bool>>,
    pub on_enter_transcript: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_exit_transcript: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Maps to: CC `useGlobalKeybindings.tsx:40-264` `GlobalKeybindingHandlers`,
/// the null-rendering component REPL mounts inside `KeybindingSetup`
/// (REPL.tsx:5858, :6090), ahead of PromptInput.
#[component]
pub fn GlobalKeybindingHandlers(
    props: &GlobalKeybindingHandlersProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let app_store = crate::state::app_state::use_set_app_state(&mut hooks);
    use_global_keybindings(
        &mut hooks,
        runtime,
        app_store,
        props
            .redraw_generation
            .expect("GlobalKeybindingHandlers redraw_generation"),
        props.screen.expect("GlobalKeybindingHandlers screen"),
        props
            .show_all_in_transcript
            .expect("GlobalKeybindingHandlers show_all_in_transcript"),
        props.on_enter_transcript.clone(),
        props.on_exit_transcript.clone(),
    );
    element!(View(width: 0u32, height: 0u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::repl::Screen;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK, UserMsgOptInGuard,
    };
    use crate::utils::test_render::{KeyBatch, play_keys};
    use futures::StreamExt;

    #[derive(Default, Props)]
    struct BriefHarnessProps {
        brief_only: bool,
        /// The screen the harness starts on.
        screen: Screen,
        /// A user binding of ctrl+shift+b to `app:toggleBrief`, which a
        /// keybindings.json can add whatever the defaults hold.
        user_binds_toggle: bool,
    }

    #[component]
    fn BriefHarness(props: &BriefHarnessProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let brief_only = props.brief_only;
        let store = hooks.use_const(move || {
            let mut state = crate::state::app_state_store::AppState::default();
            state.is_brief_only = brief_only;
            AppStore::new(state, None)
        });
        let user_binds_toggle = props.user_binds_toggle;
        let runtime = hooks.use_const(move || {
            let mut bindings = crate::keybindings::default_bindings::default_bindings();
            if user_binds_toggle {
                bindings.push(crate::keybindings::types::ParsedBinding {
                    chord: crate::keybindings::parser::parse_chord("ctrl+shift+b"),
                    action: Some("app:toggleBrief".to_string()),
                    context: ContextName::Global,
                });
            }
            KeybindingRuntime::new(bindings)
        });
        let redraw = hooks.use_state(|| 0u64);
        let initial_screen = props.screen;
        let screen = hooks.use_state(move || initial_screen);
        let show_all = hooks.use_state(|| false);
        use_global_keybindings(
            &mut hooks,
            Some(runtime),
            store.clone(),
            redraw,
            screen,
            show_all,
            None,
            None,
        );
        element! {
            Text(content: format!("brief={};screen={:?}", store.get().is_brief_only, screen.get()))
        }
    }

    fn key(code: char, modifiers: KeyModifiers) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(code));
        event.modifiers = modifiers;
        TerminalEvent::Key(event)
    }

    fn ctrl_shift_b() -> TerminalEvent {
        key('b', KeyModifiers::CONTROL | KeyModifiers::SHIFT)
    }

    fn ctrl_o() -> TerminalEvent {
        key('o', KeyModifiers::CONTROL)
    }

    /// Each settled frame after mount, one per key.
    fn harness_frames(harness: AnyElement<'static>, keys: Vec<TerminalEvent>) -> Vec<String> {
        play_keys(harness, (60, 2), KeyBatch::each(keys))
            .settled
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// `harness_frames` from the prompt screen under the default bindings.
    fn brief_frames(brief_only: bool, keys: Vec<TerminalEvent>) -> Vec<String> {
        harness_frames(element!(BriefHarness(brief_only)).into_any(), keys)
    }

    #[component]
    fn GlobalActionsHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks
            .use_const(|| AppStore::new(crate::state::app_state_store::AppState::default(), None));
        let runtime = hooks.use_const(KeybindingRuntime::with_default_bindings);
        let redraw = hooks.use_state(|| 0u64);
        let screen = hooks.use_state(crate::screens::repl::Screen::default);
        let show_all = hooks.use_state(|| false);
        use_global_keybindings(
            &mut hooks,
            Some(runtime),
            store.clone(),
            redraw,
            screen,
            show_all,
            None,
            None,
        );
        let state = store.get();
        element! {
            Text(content: format!(
                "view={:?};preview={};redraw={};screen={:?};all={}",
                state.expanded_view,
                state.show_teammate_message_preview,
                redraw.get(),
                screen.get(),
                show_all.get(),
            ))
        }
    }

    #[test]
    fn global_actions_use_shared_runtime_and_app_state_owner() {
        let mut ctrl_t = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('t'));
        ctrl_t.modifiers = KeyModifiers::CONTROL;
        let mut ctrl_shift_o = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('o'));
        ctrl_shift_o.modifiers = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        let mut ctrl_l = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('l'));
        ctrl_l.modifiers = KeyModifiers::CONTROL;
        let played = play_keys(
            element!(GlobalActionsHarness).into_any(),
            (60, 4),
            KeyBatch::all_at_once(vec![
                TerminalEvent::Key(ctrl_t),
                TerminalEvent::Key(ctrl_shift_o),
                TerminalEvent::Key(ctrl_l),
            ]),
        );
        let text = played.settled.last().expect("a frame").to_string();
        assert!(text.contains("view=Tasks"), "canvas=\n{text}");
        assert!(text.contains("preview=true"), "canvas=\n{text}");
        assert!(text.contains("redraw=1"), "canvas=\n{text}");
    }

    #[derive(Default, Props)]
    struct TranscriptCallbacksHarnessProps {
        entered: Arc<std::sync::atomic::AtomicUsize>,
        exited: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[component]
    fn TranscriptCallbacksHarness(
        props: &TranscriptCallbacksHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        use std::sync::atomic::Ordering;
        let store = hooks
            .use_const(|| AppStore::new(crate::state::app_state_store::AppState::default(), None));
        let runtime = hooks.use_const(KeybindingRuntime::with_default_bindings);
        let redraw = hooks.use_state(|| 0u64);
        let screen = hooks.use_state(crate::screens::repl::Screen::default);
        let show_all = hooks.use_state(|| false);
        let entered = Arc::clone(&props.entered);
        let exited = Arc::clone(&props.exited);
        use_global_keybindings(
            &mut hooks,
            Some(runtime),
            store,
            redraw,
            screen,
            show_all,
            Some(Arc::new(move || {
                entered.fetch_add(1, Ordering::SeqCst);
            })),
            Some(Arc::new(move || {
                exited.fetch_add(1, Ordering::SeqCst);
            })),
        );
        element! {
            Text(content: format!(
                "screen={:?};entered={};exited={}",
                screen.get(),
                props.entered.load(Ordering::SeqCst),
                props.exited.load(Ordering::SeqCst),
            ))
        }
    }
}
