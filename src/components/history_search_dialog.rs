//! Maps to: CC `components/HistorySearchDialog.tsx`.
//!
//! Safety boundary: the official dialog asynchronously reads prompt history and
//! lazily resolves pasted content before `onSelect`. Cometix keeps the official
//! picker shell, query/editing behavior, exact-then-subsequence filtering,
//! age/preview helpers, and select/cancel callbacks from explicit snapshots.
//! History file I/O and paste-store resolution remain in the prompt-history
//! runtime slice.

use crate::components::design_system::fuzzy_picker::{
    FuzzyPicker, FuzzyPickerDirection, FuzzyPickerItem, FuzzyPickerPreviewPosition,
};
use crate::components::prompt_input::input_paste::PastedContent;
use crate::hooks::use_search_input::SearchInput;
use crate::utils::format::format_relative_time_ago_millis;
use crate::utils::prompt_history::HistoryEntry;
use crate::utils::truncate::truncate_to_width;
use chrono::Utc;
use iocraft::prelude::*;
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;

const PREVIEW_ROWS: usize = 6;
const AGE_WIDTH: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimestampedHistoryEntry {
    pub display: String,
    pub timestamp_ms: i64,
    pub pasted_contents: BTreeMap<usize, PastedContent>,
}

impl TimestampedHistoryEntry {
    pub fn new(display: impl Into<String>, timestamp_ms: i64) -> Self {
        Self {
            display: display.into(),
            timestamp_ms,
            pasted_contents: BTreeMap::new(),
        }
    }

    pub fn with_pasted_contents(mut self, pasted_contents: BTreeMap<usize, PastedContent>) -> Self {
        self.pasted_contents = pasted_contents;
        self
    }
}

#[derive(Default, Props)]
pub struct HistorySearchDialogProps<'a> {
    pub initial_query: Option<String>,
    pub entries: Option<Vec<TimestampedHistoryEntry>>,
    pub now_ms: Option<i64>,
    pub on_select: HandlerMut<'a, HistoryEntry>,
    pub on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `HistorySearchDialog.tsx` `isSubsequence`.
pub fn history_search_is_subsequence(text: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let mut query_chars = query.chars();
    let mut wanted = query_chars.next();
    for ch in text.chars() {
        if Some(ch) == wanted {
            wanted = query_chars.next();
            if wanted.is_none() {
                return true;
            }
        }
    }
    false
}

/// Maps to: CC `HistorySearchDialog.tsx` `filtered` memo: exact includes first,
/// fuzzy subsequence matches second.
pub fn filter_history_search_entries(
    entries: &[TimestampedHistoryEntry],
    query: &str,
) -> Vec<TimestampedHistoryEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return entries.to_vec();
    }

    let mut exact = Vec::new();
    let mut fuzzy = Vec::new();
    for entry in entries {
        let lower = entry.display.to_lowercase();
        if lower.contains(&q) {
            exact.push(entry.clone());
        } else if history_search_is_subsequence(&lower, &q) {
            fuzzy.push(entry.clone());
        }
    }
    exact.extend(fuzzy);
    exact
}

pub fn history_search_first_line(display: &str) -> &str {
    display
        .split_once('\n')
        .map(|(first, _)| first)
        .unwrap_or(display)
}

pub fn history_search_age(timestamp_ms: i64, now_ms: i64) -> String {
    let age = format_relative_time_ago_millis(timestamp_ms, now_ms);
    let width = UnicodeWidthStr::width(age.as_str());
    format!("{}{}", age, " ".repeat(AGE_WIDTH.saturating_sub(width)))
}

pub fn history_search_empty_message(entries_loaded: bool, query: &str) -> &'static str {
    if !entries_loaded {
        "Loading…"
    } else if query.is_empty() {
        "No history yet"
    } else {
        "No matching prompts"
    }
}

pub fn history_search_preview_on_right(columns: u16) -> bool {
    columns >= 100
}

fn wrap_preview_lines(display: &str, preview_width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in display.split('\n') {
        if raw.trim().is_empty() {
            continue;
        }
        if UnicodeWidthStr::width(raw) <= preview_width {
            out.push(raw.to_string());
            continue;
        }
        let mut current = String::new();
        let mut current_width = 0usize;
        for ch in raw.chars() {
            let width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if current_width + width > preview_width && !current.is_empty() {
                out.push(current);
                current = String::new();
                current_width = 0;
            }
            current.push(ch);
            current_width += width;
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    out
}

/// Maps to: CC `HistorySearchDialog.tsx` `renderPreview` overflow copy.
pub fn history_search_preview_text(display: &str, preview_width: usize) -> String {
    let wrapped = wrap_preview_lines(display, preview_width);
    let overflow = wrapped.len() > PREVIEW_ROWS;
    let shown_count = if overflow {
        PREVIEW_ROWS.saturating_sub(1)
    } else {
        PREVIEW_ROWS
    };
    let mut shown = wrapped.into_iter().take(shown_count).collect::<Vec<_>>();
    let more = wrap_preview_lines(display, preview_width)
        .len()
        .saturating_sub(shown.len());
    if more > 0 {
        shown.push(format!("… +{more} more lines"));
    }
    shown.join("\n")
}

fn history_search_items(
    entries: &[TimestampedHistoryEntry],
    now_ms: i64,
    columns: u16,
    preview_on_right: bool,
) -> Vec<FuzzyPickerItem> {
    let list_width = if preview_on_right {
        ((usize::from(columns)).saturating_sub(6)) / 2
    } else {
        usize::from(columns).saturating_sub(6)
    };
    let row_width = list_width.saturating_sub(AGE_WIDTH + 1).max(20);
    let preview_width = if preview_on_right {
        usize::from(columns)
            .saturating_sub(list_width)
            .saturating_sub(12)
            .max(20)
    } else {
        usize::from(columns).saturating_sub(10).max(20)
    };

    entries
        .iter()
        .map(|entry| FuzzyPickerItem {
            key: entry.timestamp_ms.to_string(),
            label: format!(
                "{} {}",
                history_search_age(entry.timestamp_ms, now_ms),
                truncate_to_width(history_search_first_line(&entry.display), row_width)
            ),
            description: None,
            preview: Some(history_search_preview_text(&entry.display, preview_width)),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HistorySearchAction {
    Cancel,
    Select(HistoryEntry),
}

/// Maps to: CC `components/HistorySearchDialog.tsx` `HistorySearchDialog`.
#[component]
pub fn HistorySearchDialog<'a>(
    props: &mut HistorySearchDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let initial_query = props.initial_query.clone().unwrap_or_default();
    let initial_query_for_query = initial_query.clone();
    let initial_query_len = initial_query.encode_utf16().count();
    let mut input = SearchInput {
        columns: hooks.use_terminal_size().0 as usize,
        query: hooks.use_state(move || initial_query_for_query.clone()),
        cursor: hooks.use_state(move || initial_query_len),
    };
    let focused_index = hooks.use_state(|| 0usize);
    let mut pending_action = hooks.use_state(|| Option::<HistorySearchAction>::None);

    let pending = {
        let action = pending_action.read();
        action.clone()
    };
    if let Some(action) = pending {
        pending_action.set(None);
        match action {
            HistorySearchAction::Cancel => (props.on_cancel)(()),
            HistorySearchAction::Select(entry) => (props.on_select)(entry),
        }
    }

    let (columns, _rows) = hooks.use_terminal_size();
    let query = input.text();
    let entries_loaded = props.entries.is_some();
    let entries = props.entries.clone().unwrap_or_default();
    let filtered = filter_history_search_entries(&entries, &query);
    let now_ms = props
        .now_ms
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    let preview_on_right = history_search_preview_on_right(columns);
    let items = history_search_items(&filtered, now_ms, columns, preview_on_right);
    let item_count = items.len();

    hooks.use_terminal_events({
        let mut focused_index = focused_index;
        let mut pending_action = pending_action;
        let filtered = filtered.clone();
        move |event| {
            let TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) = event
            else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }

            let ctrl = modifiers.contains(KeyModifiers::CONTROL);
            match code {
                KeyCode::Esc => pending_action.set(Some(HistorySearchAction::Cancel)),
                KeyCode::Char('c' | 'C' | 'd' | 'D') if ctrl => {
                    pending_action.set(Some(HistorySearchAction::Cancel));
                }
                KeyCode::Up | KeyCode::Char('p') if matches!(code, KeyCode::Up) || ctrl => {
                    focused_index
                        .set((focused_index.get() + 1).min(filtered.len().saturating_sub(1)));
                }
                KeyCode::Down | KeyCode::Char('n') if matches!(code, KeyCode::Down) || ctrl => {
                    focused_index.set(focused_index.get().saturating_sub(1));
                }
                KeyCode::Enter => {
                    if let Some(entry) = filtered.get(focused_index.get()) {
                        pending_action.set(Some(HistorySearchAction::Select(HistoryEntry {
                            display: entry.display.clone(),
                            timestamp_ms: entry.timestamp_ms,
                            pasted_contents: entry.pasted_contents.clone(),
                        })));
                    }
                }
                _ => {
                    if input.handle_edit_key(&code, &modifiers) {
                        focused_index.set(0);
                    }
                }
            }
        }
    });

    element! {
        FuzzyPicker(
            title: "Search prompts".to_string(),
            placeholder: Some("Filter history…".to_string()),
            query: query.clone(),
            cursor_offset: Some(input.offset()),
            items: items,
            focused_index: focused_index.get().min(item_count.saturating_sub(1)),
            direction: FuzzyPickerDirection::Up,
            preview_position: if preview_on_right { FuzzyPickerPreviewPosition::Right } else { FuzzyPickerPreviewPosition::Bottom },
            empty_message: Some(history_search_empty_message(entries_loaded, &query).to_string()),
            select_action: Some("use".to_string()),
        )
    }
}
