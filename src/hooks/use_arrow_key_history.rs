//! Maps to: CC `hooks/useArrowKeyHistory.tsx`.
//! Up/Down history navigation is outside `use_text_input`: the text hook only
//! reports cursor fallthrough; this hook owns draft preservation, chunked
//! loading, the bash mode filter and the search hint. CC hands the hook its
//! `onSetInput` and `setCursorOffset` and reads the input through refs; here
//! the caller passes them, with the input at the press, to each navigation.

use crate::components::prompt_input::input_modes::{self, PromptInputMode};
use crate::components::prompt_input::input_paste::PastedContent;
use crate::components::prompt_input::notifications::FOOTER_TEMPORARY_STATUS_TIMEOUT;
use crate::context::notifications::{
    Notification, NotificationPriority, NotificationSegment, NotificationsWriter, use_notifications,
};
use crate::keybindings::types::ContextName;
use crate::keybindings::use_shortcut_display::use_shortcut_display;
use crate::utils::prompt_history::{self, HistoryEntry};
use crate::utils::string_utils::JsTrim;
use iocraft::hooks::Ref;
use iocraft::prelude::*;
use std::collections::BTreeMap;

type PastedContents = BTreeMap<usize, PastedContent>;

/// CC's `onSetInput(value, mode, pastedContents)`.
pub type OnSetInput<'a> = &'a mut dyn FnMut(String, PromptInputMode, PastedContents);
/// CC's `setCursorOffset`.
pub type SetCursorOffset<'a> = &'a mut dyn FnMut(usize);

/// Maps to: CC `:13-14` `HISTORY_CHUNK_SIZE`.
const HISTORY_CHUNK_SIZE: usize = 10;

/// Maps to: CC `:22-72` `loadHistoryEntries`: reads `getHistory()` up to the
/// next whole chunk past `min_count`, keeping only `mode_filter`'s entries
/// when there is one. CC also batches concurrent loads into one read
/// (`pendingLoad`); a load here runs synchronously where PromptInput takes
/// the key's history request, so there is nothing to batch. Each load reads
/// the history file anew, as each of CC's does, but whole (see
/// [`prompt_history::get_history`]).
fn load_history_entries(
    min_count: usize,
    mode_filter: Option<PromptInputMode>,
) -> Vec<HistoryEntry> {
    let target = min_count.div_ceil(HISTORY_CHUNK_SIZE) * HISTORY_CHUNK_SIZE;
    prompt_history::get_history()
        .filter(|entry| {
            mode_filter.is_none_or(|mode| {
                PromptInputMode::from(input_modes::get_mode_from_input(&entry.display)) == mode
            })
        })
        .take(target)
        .collect()
}

/// CC's `lastShownHistoryEntry` (`:93-95`): the draft kept when navigation
/// starts, with the mode it was typed in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LastShownHistoryEntry {
    display: String,
    pasted_contents: PastedContents,
    mode: Option<PromptInputMode>,
}

/// Maps to: CC `:123-134` `setInputWithCursor`.
fn set_input_with_cursor(
    on_set_input: OnSetInput<'_>,
    set_cursor_offset: SetCursorOffset<'_>,
    value: String,
    mode: PromptInputMode,
    contents: PastedContents,
    cursor_to_start: bool,
) {
    let cursor_offset = if cursor_to_start { 0 } else { value.len() };
    on_set_input(value, mode, contents);
    set_cursor_offset(cursor_offset);
}

/// Maps to: CC `:136-146` `updateInput`: an entry goes in without its mode
/// character, in its mode, with its pasted contents.
fn update_input(
    on_set_input: OnSetInput<'_>,
    set_cursor_offset: SetCursorOffset<'_>,
    display: &str,
    pasted_contents: &PastedContents,
    cursor_to_start: bool,
) {
    if display.is_empty() {
        return;
    }
    set_input_with_cursor(
        on_set_input,
        set_cursor_offset,
        input_modes::get_value_from_input(display),
        input_modes::get_mode_from_input(display).into(),
        pasted_contents.clone(),
        cursor_to_start,
    );
}

#[derive(Clone)]
pub struct ArrowKeyHistoryState {
    /// CC `historyIndex` (`:92`): the entry the input shows, read by
    /// PromptInput.
    pub history_index: State<usize>,
    /// CC `historyIndexRef` (`:106`): the entry the next Up targets, moved at
    /// the press. Signed as CC's number is: after the cache is reset at a
    /// press, a failed navigation's rollback leaves it at -1.
    history_index_ref: Ref<isize>,
    last_shown_history_entry: State<Option<LastShownHistoryEntry>>,
    has_shown_search_hint: Ref<bool>,
    history_cache: Ref<Vec<HistoryEntry>>,
    history_cache_mode_filter: Ref<Option<PromptInputMode>>,
    initial_mode_filter: Ref<Option<PromptInputMode>>,
    notifications: NotificationsWriter,
    search_history_shortcut: String,
}

impl ArrowKeyHistoryState {
    /// Maps to: CC `:148-164` `showSearchHint`.
    fn show_search_hint(&mut self) {
        let text = format!("{} to search history", self.search_history_shortcut);
        self.notifications.add_notification(
            Notification::text(
                "search-history-hint",
                text.clone(),
                NotificationPriority::Immediate,
            )
            .with_timeout_ms(FOOTER_TEMPORARY_STATUS_TIMEOUT)
            .with_segments(vec![NotificationSegment::text(text).with_dim(true)]),
        );
    }

    /// Maps to: CC `:166-234` `onHistoryUp`, given the input, pasted contents
    /// and mode at the press (CC's refs). CC finishes after an `await`; the
    /// load here is synchronous.
    pub fn on_history_up(
        &mut self,
        input_at_press: &str,
        pasted_contents_at_press: &PastedContents,
        mode_at_press: PromptInputMode,
        on_set_input: OnSetInput<'_>,
        set_cursor_offset: SetCursorOffset<'_>,
    ) {
        let target_index = self.history_index_ref.get();
        self.history_index_ref.set(target_index + 1);

        if target_index == 0 {
            self.initial_mode_filter
                .set((mode_at_press == PromptInputMode::Bash).then_some(mode_at_press));
            let has_input = !input_at_press.js_trim().is_empty();
            self.last_shown_history_entry
                .set(has_input.then(|| LastShownHistoryEntry {
                    display: input_at_press.to_string(),
                    pasted_contents: pasted_contents_at_press.clone(),
                    mode: Some(mode_at_press),
                }));
        }

        let mode_filter = self.initial_mode_filter.get();
        let needed_count = target_index + 1;

        // `:198-203`: a changed mode filter invalidates the cache — and, as in
        // CC, resets the index ref this press already moved.
        if self.history_cache_mode_filter.get() != mode_filter {
            self.history_cache.set(Vec::new());
            self.history_cache_mode_filter.set(mode_filter);
            self.history_index_ref.set(0);
        }

        let cached = self.history_cache.read().len();
        if (cached as isize) < needed_count {
            let entries = load_history_entries(needed_count as usize, mode_filter);
            // Only a longer load replaces the cache (`:209-213`).
            if entries.len() > cached {
                self.history_cache.set(entries);
            }
        }

        let cache_len = self.history_cache.read().len() as isize;
        if target_index >= cache_len {
            // `:216-222`: roll the ref back; the draft stays.
            self.history_index_ref.set(self.history_index_ref.get() - 1);
            return;
        }

        let new_index = target_index + 1;
        self.history_index
            .set(usize::try_from(new_index).unwrap_or(0));
        let entry = usize::try_from(target_index)
            .ok()
            .and_then(|index| self.history_cache.read().get(index).cloned());
        if let Some(entry) = entry {
            update_input(
                on_set_input,
                set_cursor_offset,
                &entry.display,
                &entry.pasted_contents,
                true,
            );
        }

        // `:228-232`: the hint shows once, after the second entry.
        if new_index >= 2 && !self.has_shown_search_hint.get() {
            self.has_shown_search_hint.set(true);
            self.show_search_hint();
        }
    }

    /// Maps to: CC `:236-264` `onHistoryDown`: whether navigation was already
    /// at the bottom.
    pub fn on_history_down(
        &mut self,
        on_set_input: OnSetInput<'_>,
        set_cursor_offset: SetCursorOffset<'_>,
    ) -> bool {
        let current_index = self.history_index_ref.get();
        if current_index > 1 {
            self.history_index_ref.set(current_index - 1);
            self.history_index.set((current_index - 1) as usize);
            let entry = self
                .history_cache
                .read()
                .get((current_index - 2) as usize)
                .cloned();
            if let Some(entry) = entry {
                update_input(
                    on_set_input,
                    set_cursor_offset,
                    &entry.display,
                    &entry.pasted_contents,
                    false,
                );
            }
        } else if current_index == 1 {
            self.history_index_ref.set(0);
            self.history_index.set(0);
            let last_shown = self.last_shown_history_entry.read().clone();
            match last_shown {
                // Restore the draft in the mode it was typed in.
                Some(LastShownHistoryEntry {
                    display,
                    pasted_contents,
                    mode: Some(mode),
                }) => set_input_with_cursor(
                    on_set_input,
                    set_cursor_offset,
                    display,
                    mode,
                    pasted_contents,
                    false,
                ),
                Some(LastShownHistoryEntry {
                    display,
                    pasted_contents,
                    mode: None,
                }) => update_input(
                    on_set_input,
                    set_cursor_offset,
                    &display,
                    &pasted_contents,
                    false,
                ),
                // In a filtered mode, the cleared input stays in that mode.
                None => set_input_with_cursor(
                    on_set_input,
                    set_cursor_offset,
                    String::new(),
                    self.initial_mode_filter
                        .get()
                        .unwrap_or(PromptInputMode::Prompt),
                    PastedContents::new(),
                    false,
                ),
            }
        }
        current_index <= 0
    }

    /// Maps to: CC `:266-274` `resetHistory`.
    pub fn reset(&mut self) {
        self.last_shown_history_entry.set(None);
        self.history_index.set(0);
        self.history_index_ref.set(0);
        self.initial_mode_filter.set(None);
        self.notifications
            .remove_notification("search-history-hint");
        self.history_cache.set(Vec::new());
        self.history_cache_mode_filter.set(None);
    }

    /// Maps to: CC `:276-278` `dismissSearchHint`.
    pub fn dismiss_search_hint(&mut self) {
        self.notifications
            .remove_notification("search-history-hint");
    }
}

/// Maps to: CC `:74-288` `useArrowKeyHistory`. The search hint's shortcut is
/// the one `ConfigurableShortcutHint` would show (`:153-158`).
/// `has_shown_search_hint` is CC's `hasShownSearchHintRef` held by the REPL
/// (see PromptInput's prop of that name); without one it is this mount's.
pub fn use_arrow_key_history(
    hooks: &mut Hooks,
    has_shown_search_hint: Option<Ref<bool>>,
) -> ArrowKeyHistoryState {
    let notifications = use_notifications(hooks);
    let search_history_shortcut =
        use_shortcut_display(hooks, "history:search", ContextName::Global, "ctrl+r");
    let local_has_shown_search_hint = hooks.use_ref(|| false);
    ArrowKeyHistoryState {
        history_index: hooks.use_state(|| 0usize),
        history_index_ref: hooks.use_ref(|| 0isize),
        last_shown_history_entry: hooks.use_state(|| Option::<LastShownHistoryEntry>::None),
        has_shown_search_hint: has_shown_search_hint.unwrap_or(local_has_shown_search_hint),
        history_cache: hooks.use_ref(Vec::<HistoryEntry>::new),
        history_cache_mode_filter: hooks.use_ref(|| Option::<PromptInputMode>::None),
        initial_mode_filter: hooks.use_ref(|| Option::<PromptInputMode>::None),
        notifications,
        search_history_shortcut,
    }
}
