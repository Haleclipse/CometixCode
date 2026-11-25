//! Maps to: CC `hooks/usePromptSuggestion.ts` — the prompt suggestion the
//! forked agent in the query loop generated, as PromptInput shows, accepts
//! and settles it.
//!
//! The three refs CC keeps for engagement depth (`:44-63`, the first
//! keystroke, the terminal focus when shown and the last shown stamp) and the
//! `tengu_prompt_suggestion` event they feed (`:119-157`) are telemetry,
//! which the port does not implement; the outcome's effect on state, the
//! reset, is kept.

use crate::state::app_state_store::PromptSuggestionState;
use crate::state::store::{AppStore, UpdateDecision};
use crate::utils::process_env::JsTruthy as _;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `usePromptSuggestion.ts:10-13` `Props`.
pub struct UsePromptSuggestionProps<'a> {
    pub input_value: &'a str,
    pub is_assistant_responding: bool,
}

/// What `usePromptSuggestion` returns (`:16-26`): the suggestion to show and
/// the three callbacks, which read this render's suggestion as CC's
/// `useCallback` closures do.
#[derive(Clone)]
pub struct UsePromptSuggestion {
    /// CC `suggestion` (`:37-38`): none while the assistant responds or the
    /// input has text.
    pub suggestion: Option<String>,
    prompt_suggestion: PromptSuggestionState,
    set_app_state: AppStore,
}

/// Maps to: CC `usePromptSuggestion.ts:15-177`.
pub fn use_prompt_suggestion(
    hooks: &mut Hooks,
    props: UsePromptSuggestionProps<'_>,
) -> UsePromptSuggestion {
    let prompt_suggestion =
        crate::state::app_state::use_app_state(hooks, |state| state.prompt_suggestion.clone());
    let set_app_state = crate::state::app_state::use_set_app_state(hooks);
    let suggestion = prompt_suggestion_for_input(
        &prompt_suggestion,
        props.input_value,
        props.is_assistant_responding,
    );
    UsePromptSuggestion {
        suggestion,
        prompt_suggestion,
        set_app_state,
    }
}

/// CC `:37-38`.
fn prompt_suggestion_for_input(
    prompt_suggestion: &PromptSuggestionState,
    input_value: &str,
    is_assistant_responding: bool,
) -> Option<String> {
    if is_assistant_responding || !input_value.is_empty() {
        None
    } else {
        prompt_suggestion.text.clone()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

impl UsePromptSuggestion {
    /// CC `isValidSuggestion` (`:40`): `suggestionText && shownAt > 0`.
    fn is_valid_suggestion(&self) -> bool {
        self.prompt_suggestion.text.as_deref().truthy().is_some()
            && self.prompt_suggestion.shown_at > 0
    }

    /// Maps to: CC `resetSuggestion` (`:66-79`): the speculation goes, then
    /// the suggestion.
    fn reset_suggestion(&self) {
        crate::services::prompt_suggestion::speculation::abort_speculation_for_store(
            &self.set_app_state,
        );
        self.set_app_state.replace_with(|state| {
            state.prompt_suggestion = PromptSuggestionState::default();
        });
    }

    /// Maps to: CC `markAccepted` (`:81-90`).
    pub fn mark_accepted(&self) {
        if !self.is_valid_suggestion() {
            return;
        }
        self.set_app_state.replace_with(|state| {
            state.prompt_suggestion.accepted_at = now_ms();
        });
    }

    /// Maps to: CC `markShown` (`:92-108`). The check is on the store's
    /// state, inside the update, as CC's is; called again once shown, it
    /// leaves the state alone.
    pub fn mark_shown(&self) {
        self.set_app_state.set_state(|prev| {
            if prev.prompt_suggestion.shown_at != 0
                || prev.prompt_suggestion.text.as_deref().truthy().is_none()
            {
                return UpdateDecision::Same(());
            }
            let mut next = (**prev).clone();
            next.prompt_suggestion.shown_at = now_ms();
            UpdateDecision::Replace {
                next: Arc::new(next),
                result: (),
            }
        });
    }

    /// Maps to: CC `logOutcomeAtSubmission` (`:110-169`): a suggestion that
    /// was shown is settled at submission, reset unless `skip_reset` (the
    /// speculation it would abort is about to be accepted).
    pub fn log_outcome_at_submission(&self, _final_input: &str, skip_reset: bool) {
        if !self.is_valid_suggestion() {
            return;
        }
        if !skip_reset {
            self.reset_suggestion();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::{AppState, SpeculationState};
    use crate::utils::test_render::{KeyBatch, play_keys};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn shown(text: &str, shown_at: u64) -> PromptSuggestionState {
        PromptSuggestionState {
            text: Some(text.to_string()),
            prompt_id: Some("user_intent".to_string()),
            shown_at,
            accepted_at: 0,
            generation_request_id: None,
        }
    }

    #[derive(Default, Props)]
    struct ProbeProps {
        input_value: String,
        is_assistant_responding: bool,
    }

    /// Draws the hook's suggestion and the store's suggestion state; `a`
    /// calls `mark_accepted`, `s` `mark_shown`, `l` and `k`
    /// `log_outcome_at_submission` without and with `skip_reset`.
    #[component]
    fn Probe(props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let result = use_prompt_suggestion(
            &mut hooks,
            UsePromptSuggestionProps {
                input_value: &props.input_value,
                is_assistant_responding: props.is_assistant_responding,
            },
        );
        let state = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.prompt_suggestion.clone()
        });
        let speculation_active = crate::state::app_state::use_app_state(&mut hooks, |state| {
            matches!(state.speculation, SpeculationState::Active(_))
        });
        let for_keys = result.clone();
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event
                && kind != KeyEventKind::Release
            {
                match code {
                    KeyCode::Char('a') => for_keys.mark_accepted(),
                    KeyCode::Char('s') => for_keys.mark_shown(),
                    KeyCode::Char('l') => for_keys.log_outcome_at_submission("typed", false),
                    KeyCode::Char('k') => for_keys.log_outcome_at_submission("typed", true),
                    _ => {}
                }
            }
        });
        element! {
            Text(content: format!(
                "suggestion={:?} text={:?} shown={} accepted={} speculation={}",
                result.suggestion,
                state.text,
                state.shown_at > 0,
                state.accepted_at > 0,
                speculation_active,
            ))
        }
    }

    fn mount(store: &AppStore, input_value: &str, responding: bool) -> AnyElement<'static> {
        let input_value = input_value.to_string();
        element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(move || {
                    element!(Probe(
                        input_value: input_value.clone(),
                        is_assistant_responding: responding,
                    ))
                    .into_any()
                }),
            )
        }
        .into_any()
    }

    fn store_with(prompt_suggestion: PromptSuggestionState) -> AppStore {
        let mut initial = AppState::default();
        initial.prompt_suggestion = prompt_suggestion;
        AppStore::new(initial, None)
    }

    /// The frame after the last batch, before the exit key.
    fn settled_text(played: &crate::utils::test_render::Played) -> String {
        played
            .settled
            .last()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    #[test]
    fn the_suggestion_is_hidden_while_responding_or_typing_like_official() {
        let state = shown("run the tests", 1);
        assert_eq!(
            prompt_suggestion_for_input(&state, "", false).as_deref(),
            Some("run the tests")
        );
        assert_eq!(prompt_suggestion_for_input(&state, "x", false), None);
        assert_eq!(prompt_suggestion_for_input(&state, "", true), None);
    }

    #[test]
    fn mark_shown_stamps_an_unshown_suggestion_once_like_official() {
        let store = store_with(shown("run the tests", 0));
        let played = play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('s'))])],
        );
        assert!(
            store.get().prompt_suggestion.shown_at > 0,
            "{}",
            settled_text(&played)
        );
        // Shown already: the call leaves the stamp alone.
        let store = store_with(shown("run the tests", 1));
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('s'))])],
        );
        assert_eq!(store.get().prompt_suggestion.shown_at, 1);

        // No text: nothing to stamp.
        let store = store_with(PromptSuggestionState::default());
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('s'))])],
        );
        assert_eq!(store.get().prompt_suggestion.shown_at, 0);
    }

    #[test]
    fn mark_accepted_needs_a_shown_suggestion_like_official() {
        // Not shown yet: not a valid suggestion, nothing written.
        let store = store_with(shown("run the tests", 0));
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('a'))])],
        );
        assert_eq!(store.get().prompt_suggestion.accepted_at, 0);

        // An empty text is not one either (JS truthiness).
        let store = store_with(shown("", 1));
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('a'))])],
        );
        assert_eq!(store.get().prompt_suggestion.accepted_at, 0);

        let store = store_with(shown("run the tests", 1));
        let played = play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('a'))])],
        );
        let settled = settled_text(&played);
        assert!(settled.contains("accepted=true"), "{settled}");
    }

    fn active_speculation(store: &AppStore) -> crate::tool::AbortController {
        let context = crate::tool::ToolUseContext::default().with_app_store(store.clone());
        let cache = Arc::new(crate::utils::forked_agent::CacheSafeParams {
            system_prompt: Vec::new(),
            user_context: Default::default(),
            system_context: Default::default(),
            tool_use_context: context,
            fork_context_messages: Arc::new(Vec::new()),
        });
        let abort = crate::tool::AbortController::default();
        store.replace_with(|state| {
            state.speculation =
                SpeculationState::Active(crate::state::app_state_store::ActiveSpeculationState {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    abort_controller: abort.clone(),
                    start_time: now_ms(),
                    messages: Arc::new(std::sync::Mutex::new(Vec::new())),
                    written_paths: Arc::new(std::sync::Mutex::new(Default::default())),
                    boundary: None,
                    suggestion_length: 4,
                    tool_use_count: 0,
                    is_pipelined: false,
                    cache_safe_params: cache,
                    pipelined_suggestion: None,
                });
        });
        abort
    }

    #[test]
    fn the_outcome_at_submission_resets_and_aborts_the_speculation_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = store_with(shown("run the tests", 1));
        let abort = active_speculation(&store);
        let played = play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('l'))])],
        );
        let settled = settled_text(&played);
        assert!(settled.contains("text=None"), "{settled}");
        assert!(settled.contains("speculation=false"), "{settled}");
        assert!(abort.is_aborted());
    }

    #[test]
    fn skip_reset_keeps_the_suggestion_and_its_speculation_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = store_with(shown("run the tests", 1));
        let abort = active_speculation(&store);
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('k'))])],
        );
        assert_eq!(
            store.get().prompt_suggestion.text.as_deref(),
            Some("run the tests")
        );
        assert!(matches!(
            store.get().speculation,
            SpeculationState::Active(_)
        ));
        assert!(!abort.is_aborted());
    }

    #[test]
    fn an_unshown_suggestion_is_not_settled_at_submission_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = store_with(shown("run the tests", 0));
        let abort = active_speculation(&store);
        play_keys(
            mount(&store, "", false),
            (120, 4),
            vec![KeyBatch::new(vec![key(KeyCode::Char('l'))])],
        );
        assert_eq!(
            store.get().prompt_suggestion.text.as_deref(),
            Some("run the tests")
        );
        assert!(!abort.is_aborted());
    }
}
