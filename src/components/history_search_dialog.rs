//! Maps to: CC `components/HistorySearchDialog.tsx`.
//!
//! Safety boundary: the official dialog asynchronously reads prompt history and
//! lazily resolves pasted content before `onSelect`. Cometix takes the entries
//! as a snapshot from its caller and selects the snapshot's pasted content;
//! history file I/O and paste-store resolution remain in the prompt-history
//! runtime slice. The picker, its rows and its preview follow CC.

use crate::components::design_system::fuzzy_picker::{
    FuzzyPicker, FuzzyPickerDirection, FuzzyPickerEmptyMessage, FuzzyPickerPreviewPosition,
};
use crate::components::prompt_input::input_paste::PastedContent;
use crate::utils::format::format_relative_time_ago_millis;
use crate::utils::prompt_history::HistoryEntry;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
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

/// Maps to: CC `HistorySearchDialog.tsx:26-32` `Item`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    entry: TimestampedHistoryEntry,
    display: String,
    lower: String,
    first_line: String,
    age: String,
}

/// Maps to: CC `HistorySearchDialog.tsx:55-64`, one loaded entry.
fn history_search_item(entry: TimestampedHistoryEntry, now_ms: i64) -> Item {
    let display = entry.display.clone();
    let first_line = display
        .split_once('\n')
        .map(|(first, _)| first)
        .unwrap_or(display.as_str())
        .to_string();
    let age = format_relative_time_ago_millis(entry.timestamp_ms, now_ms);
    let pad = AGE_WIDTH.saturating_sub(UnicodeWidthStr::width(age.as_str()));
    Item {
        lower: display.to_lowercase(),
        first_line,
        age: format!("{age}{}", " ".repeat(pad)),
        display,
        entry,
    }
}

/// Maps to: CC `HistorySearchDialog.tsx:164-170` `isSubsequence`, over UTF-16
/// units as JS string indexing is.
fn is_subsequence(text: &str, query: &str) -> bool {
    let query = query.encode_utf16().collect::<Vec<_>>();
    let mut j = 0;
    for unit in text.encode_utf16() {
        if j >= query.len() {
            break;
        }
        if unit == query[j] {
            j += 1;
        }
    }
    j == query.len()
}

/// Maps to: CC `HistorySearchDialog.tsx:73-87` `filtered`: exact includes
/// first, subsequence matches second.
fn filter_items(items: &[Item], query: &str) -> Vec<Item> {
    let q = query.js_trim().to_lowercase();
    if q.is_empty() {
        return items.to_vec();
    }
    let mut exact = Vec::new();
    let mut fuzzy = Vec::new();
    for item in items {
        if item.lower.contains(&q) {
            exact.push(item.clone());
        } else if is_subsequence(&item.lower, &q) {
            fuzzy.push(item.clone());
        }
    }
    exact.extend(fuzzy);
    exact
}

/// Maps to: CC `HistorySearchDialog.tsx:134-142`: the hard-wrapped rows with
/// blank ones dropped, cut to `PREVIEW_ROWS` with room for the overflow line,
/// and how many were left out.
fn preview_rows(display: &str, preview_width: usize) -> (Vec<String>, usize) {
    let wrapped = iocraft::wrap_ansi(
        display,
        preview_width,
        WrapAnsiOptions {
            hard: true,
            ..WrapAnsiOptions::default()
        },
    )
    .split('\n')
    .filter(|row| !row.js_trim().is_empty())
    .map(str::to_string)
    .collect::<Vec<_>>();
    let overflow = wrapped.len() > PREVIEW_ROWS;
    let shown_count = if overflow {
        PREVIEW_ROWS - 1
    } else {
        PREVIEW_ROWS
    };
    let total = wrapped.len();
    let shown = wrapped.into_iter().take(shown_count).collect::<Vec<_>>();
    let more = total - shown.len();
    (shown, more)
}

#[derive(Default, Props)]
pub struct HistorySearchDialogProps<'a> {
    pub initial_query: Option<String>,
    pub entries: Option<Vec<TimestampedHistoryEntry>>,
    pub on_select: HandlerMut<'a, HistoryEntry>,
    pub on_cancel: HandlerMut<'a, ()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HistorySearchAction {
    Cancel,
    Select(HistoryEntry),
}

/// Maps to: CC `components/HistorySearchDialog.tsx:34-162` `HistorySearchDialog`.
#[component]
pub fn HistorySearchDialog<'a>(
    props: &mut HistorySearchDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // CC `:39` `useRegisterOverlay('history-search')`: the cancel handler
    // leaves Escape to the dialog while it is open.
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(store, "history-search")
        })
    });
    let (columns, _rows) = hooks.use_terminal_size();
    // CC `:43`.
    let query = hooks.use_state({
        let initial_query = props.initial_query.clone().unwrap_or_default();
        move || initial_query
    });
    // The picker's callbacks are `'static`; they hand their action to this
    // render, which owns the caller's borrowed handlers.
    let mut pending_action = hooks.use_state(|| Option::<HistorySearchAction>::None);
    let pending = pending_action.read().clone();
    if let Some(action) = pending {
        pending_action.set(None);
        match action {
            HistorySearchAction::Cancel => (props.on_cancel)(()),
            HistorySearchAction::Select(entry) => (props.on_select)(entry),
        }
    }

    // CC `:42,:45-71`: `items` is `null` until the load finishes, and each
    // entry's age is formatted once at that moment. The entries snapshot
    // stands for the load, and the Items are built once at mount.
    let items = hooks.use_state({
        let entries = props.entries.clone();
        move || {
            let now_ms = Utc::now().timestamp_millis();
            entries.map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| history_search_item(entry, now_ms))
                    .collect::<Vec<_>>()
            })
        }
    });
    let items_loaded = items.read().is_some();
    let current_query = query.read().clone();
    let filtered = {
        let items = items.read();
        filter_items(items.as_deref().unwrap_or_default(), &current_query)
    };

    // CC `:89-96`.
    let columns = i64::from(columns);
    let preview_on_right = columns >= 100;
    let list_width = if preview_on_right {
        (columns - 6).div_euclid(2)
    } else {
        columns - 6
    };
    let row_width = 20.max(list_width - AGE_WIDTH as i64 - 1) as usize;
    let preview_width = (if preview_on_right {
        20.max(columns - list_width - 12)
    } else {
        20.max(columns - 10)
    }) as usize;

    let result_count = filtered.len();
    let query_length = current_query.encode_utf16().count();

    element! {
        FuzzyPicker<Item>(
            title: "Search prompts".to_string(),
            placeholder: Some("Filter history…".to_string()),
            initial_query: props.initial_query.clone(),
            items: filtered,
            get_key: |item: Item| item.entry.timestamp_ms.to_string(),
            // The picker's handlers are `Fn`; each writes through its own copy
            // of the `State` handle.
            on_query_change: move |next: String| {
                let mut query = query;
                query.set(next);
            },
            on_select: move |item: Item| {
                let mut pending_action = pending_action;
                crate::services::analytics::log_event(
                    "tengu_history_picker_select",
                    serde_json::json!({
                        "result_count": result_count,
                        "query_length": query_length,
                    }),
                );
                pending_action.set(Some(HistorySearchAction::Select(HistoryEntry {
                    display: item.entry.display,
                    timestamp_ms: item.entry.timestamp_ms,
                    pasted_contents: item.entry.pasted_contents,
                })));
            },
            on_cancel: move |_| {
                let mut pending_action = pending_action;
                pending_action.set(Some(HistorySearchAction::Cancel));
            },
            // CC `:114-120`.
            empty_message: Some(FuzzyPickerEmptyMessage::FromQuery(Handler::from(move |q: String| {
                if !items_loaded {
                    "Loading…".to_string()
                } else if !q.is_empty() {
                    "No matching prompts".to_string()
                } else {
                    "No history yet".to_string()
                }
            }))),
            select_action: Some("use".to_string()),
            direction: FuzzyPickerDirection::Up,
            preview_position: if preview_on_right { FuzzyPickerPreviewPosition::Right } else { FuzzyPickerPreviewPosition::Bottom },
            // CC `:124-132`.
            render_item: move |(item, is_focused): (Item, bool)| {
                let mut age = StyledSegment::new(item.age);
                age.styles.color = Some(theme.inactive);
                let mut first_line = StyledSegment::new(format!(
                    " {}",
                    truncate_to_width(&item.first_line, row_width)
                ));
                first_line.styles.color = is_focused.then_some(theme.suggestion);
                element! { Text(segments: Some(vec![age, first_line])) }.into_any()
            },
            // CC `:133-159`.
            render_preview: Some(Handler::from(move |item: Item| {
                let (shown, more) = preview_rows(&item.display, preview_width);
                element! {
                    View(
                        flex_direction: FlexDirection::Column,
                        border_style: BorderStyle::Round,
                        border_dim_color: true,
                        padding_x: 1u32,
                        height: (PREVIEW_ROWS + 2) as u32,
                    ) {
                        #(shown.into_iter().enumerate().map(|(i, row)| element! {
                            Text(key: i, content: row, color: theme.inactive)
                        }))
                        #((more > 0).then(|| element! {
                            Text(content: format!("… +{more} more lines"), color: theme.inactive)
                        }))
                    }
                }
                .into_any()
            })),
        )
    }
}
