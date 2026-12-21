//! Maps to: CC `components/QuickOpenDialog.tsx`.
//!
//! The picker, its rows, its preview and the query/focus/preview flow follow
//! CC. Two sources are still Cometix stand-ins: the file list comes from a
//! project walk filtered here (CC asks `generateFileSuggestions(q, true)`), and
//! the preview is a synchronous read (CC `readFileInRange` with an abort per
//! navigation); Enter hands the file to the prompt editor's runtime, where CC
//! calls `openFileInExternalEditor` — `opened_editor` is that runtime's
//! result, and `onDone` waits for its async handoff where CC returns at once.

use crate::components::design_system::fuzzy_picker::{
    FuzzyPicker, FuzzyPickerDirection, FuzzyPickerEmptyMessage, FuzzyPickerPreviewPosition,
    PickerAction,
};
use crate::components::design_system::loading_state::LoadingState;
use crate::utils::highlight_match::highlight_match;
use crate::utils::prompt_editor::ExternalEditorRuntime;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use crate::utils::truncate::{truncate_path_middle, truncate_to_width};
use iocraft::prelude::*;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const VISIBLE_RESULTS: i64 = 8;
const PREVIEW_LINES: usize = 20;
const MAX_DISCOVERED_FILES: usize = 20_000;
/// CC `hooks/fileSuggestions.ts:617` `MAX_SUGGESTIONS`.
const MAX_SUGGESTIONS: usize = 15;

fn discover_quick_open_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, directory: &Path, files: &mut Vec<String>) {
        if files.len() >= MAX_DISCOVERED_FILES {
            return;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if files.len() >= MAX_DISCOVERED_FILES {
                break;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if matches!(name.as_ref(), ".git" | "node_modules" | "target") {
                    continue;
                }
                walk(root, &path, files);
            } else if path.is_file() {
                if let Ok(relative) = path.strip_prefix(root) {
                    files.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    let mut files = Vec::new();
    walk(root, root, &mut files);
    files
}

/// Stand-in for CC `readFileInRange(absolute, 0, lines)` (`:95-109`); `None`
/// is its rejection.
fn read_quick_open_preview(root: &Path, relative: &str, max_lines: usize) -> Option<String> {
    let file = std::fs::File::open(root.join(relative)).ok()?;
    Some(
        std::io::BufReader::new(file)
            .lines()
            .take(max_lines)
            .filter_map(Result::ok)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Maps to: CC `QuickOpenDialog.tsx` separator normalization before
/// `setResults(paths)` (`:76`).
pub fn normalize_quick_open_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// Stand-in for CC `generateFileSuggestions(q, true)` and the directory
/// filtering after it (`:65-77`): exact-contains before a subsequence
/// fallback over the walked list, capped at `MAX_SUGGESTIONS` as CC's
/// `results.slice(0, MAX_SUGGESTIONS)` is (`fileSuggestions.ts:617,732,739`).
/// The walk itself is capped at `MAX_DISCOVERED_FILES`, which CC's index has
/// no counterpart for.
pub fn filter_quick_open_paths(paths: &[String], query: &str) -> Vec<String> {
    let q = query.js_trim().to_lowercase();
    let mut exact = Vec::new();
    let mut fuzzy = Vec::new();
    for path in paths {
        let normalized = normalize_quick_open_path(path);
        if normalized.ends_with('/') {
            continue;
        }
        let lower = normalized.to_lowercase();
        if lower.contains(&q) {
            exact.push(normalized);
        } else if is_subsequence(&lower, &q) {
            fuzzy.push(normalized);
        }
    }
    exact.extend(fuzzy);
    exact.truncate(MAX_SUGGESTIONS);
    exact
}

fn is_subsequence(text: &str, query: &str) -> bool {
    let mut query_chars = query.chars();
    let mut wanted = query_chars.next();
    for ch in text.chars() {
        if wanted.is_none() {
            break;
        }
        if Some(ch) == wanted {
            wanted = query_chars.next();
        }
    }
    wanted.is_none()
}

/// Maps to: CC `QuickOpenDialog.tsx:39-42` preview state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Preview {
    path: String,
    content: String,
}

#[derive(Default, Props)]
pub struct QuickOpenDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub on_insert: HandlerMut<'a, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum QuickOpenAction {
    Done,
    Insert(String),
}

/// Maps to: CC `components/QuickOpenDialog.tsx:29-182` `QuickOpenDialog`.
#[component]
pub fn QuickOpenDialog<'a>(
    props: &mut QuickOpenDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:30` `useRegisterOverlay('quick-open')`: the cancel handler leaves
    // Escape to the dialog while it is open.
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(store, "quick-open")
        })
    });
    let theme = *hooks.use_context::<Theme>();
    let (columns, rows) = hooks.use_terminal_size();
    let (columns, rows) = (i64::from(columns), i64::from(rows));
    // CC `:32-34`.
    let visible_results = VISIBLE_RESULTS.min(4.max(rows - 14));

    // CC `:36-43`.
    let results = hooks.use_state(Vec::<String>::new);
    let query = hooks.use_state(String::new);
    let focused_path = hooks.use_state(|| Option::<String>::None);
    let mut preview = hooks.use_state(|| Option::<Preview>::None);
    let walked_paths = hooks.use_state(|| discover_quick_open_files(&crate::utils::cwd::get_cwd()));

    let mut pending_action = hooks.use_state(|| Option::<QuickOpenAction>::None);
    let pending = pending_action.read().clone();
    if let Some(action) = pending {
        pending_action.set(None);
        match action {
            QuickOpenAction::Done => (props.on_done)(()),
            QuickOpenAction::Insert(text) => {
                (props.on_insert)(text);
                (props.on_done)(());
            }
        }
    }

    // CC `:46-52`.
    let preview_on_right = columns >= 120;
    let effective_preview_lines = if preview_on_right {
        (VISIBLE_RESULTS - 1) as usize
    } else {
        PREVIEW_LINES
    };

    // CC `:81-111`: load a short preview of the focused file; no focus clears
    // it so the empty state renders.
    let current_focused_path = focused_path.read().clone();
    hooks.use_effect(
        {
            let focused_path = current_focused_path.clone();
            move || {
                let Some(focused_path) = focused_path else {
                    preview.set(None);
                    return;
                };
                let content = read_quick_open_preview(
                    &crate::utils::cwd::get_cwd(),
                    &focused_path,
                    effective_preview_lines,
                )
                .unwrap_or_else(|| "(preview unavailable)".to_string());
                preview.set(Some(Preview {
                    path: focused_path,
                    content,
                }));
            }
        },
        (current_focused_path, effective_preview_lines),
    );

    // CC `:113-118`.
    let max_path_width = (if preview_on_right {
        20.max(((columns - 10) as f64 * 0.4).floor() as i64)
    } else {
        20.max(columns - 8)
    }) as usize;
    let preview_width = (if preview_on_right {
        40.max(columns - max_path_width as i64 - 14)
    } else {
        columns - 6
    })
    .max(0) as usize;

    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    // The channel carries the count at Enter time: `use_future` runs only the
    // first closure it is given, so anything read in render would stay at the
    // first frame's value.
    let editor_channel =
        hooks.use_const(|| Arc::new(async_channel::unbounded::<(PathBuf, usize)>()));
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok((path, result_count)) = editor_receiver.recv().await {
            let opened = match editor_runtime {
                Some(runtime) => runtime.edit_file(&path).await.content.is_some(),
                None => false,
            };
            // CC `:122-125`. `opened_editor` stands in for
            // `openFileInExternalEditor`'s boolean until that is ported
            // (UI-138b), and the prompt-editor runtime's handoff is async where
            // CC returns at once and calls `onDone` right away.
            crate::services::analytics::log_event(
                "tengu_quick_open_select",
                serde_json::json!({
                    "result_count": result_count,
                    "opened_editor": opened,
                }),
            );
            pending_action.set(Some(QuickOpenAction::Done));
        }
    });

    // CC `:129-136`.
    let handle_insert = move |path: String, mention: bool| {
        let mut pending_action = pending_action;
        let text = if mention {
            format!("@{path} ")
        } else {
            format!("{path} ")
        };
        crate::services::analytics::log_event(
            "tengu_quick_open_insert",
            serde_json::json!({
                "result_count": results.read().len(),
                "mention": mention,
            }),
        );
        pending_action.set(Some(QuickOpenAction::Insert(text)));
    };

    let items = results.read().clone();
    let current_query = query.read().clone();
    let current_preview = preview.read().clone();
    let editor_sender = editor_channel.0.clone();

    element! {
        FuzzyPicker<String>(
            title: "Quick Open".to_string(),
            placeholder: Some("Type to search files…".to_string()),
            items: items,
            get_key: |path: String| path,
            visible_count: Some(visible_results),
            direction: FuzzyPickerDirection::Up,
            preview_position: if preview_on_right { FuzzyPickerPreviewPosition::Right } else { FuzzyPickerPreviewPosition::Bottom },
            // CC `:56-79` `handleQueryChange`.
            on_query_change: move |q: String| {
                let mut query = query;
                let mut results = results;
                query.set(q.clone());
                if q.js_trim().is_empty() {
                    results.set(Vec::new());
                    return;
                }
                let paths = filter_quick_open_paths(&walked_paths.read(), &q);
                results.set(paths);
            },
            on_focus: Some(Handler::from(move |path: Option<String>| {
                let mut focused_path = focused_path;
                focused_path.set(path);
            })),
            // CC `:120-127` `handleOpen`.
            on_select: move |path: String| {
                let mut pending_action = pending_action;
                let absolute = crate::utils::cwd::get_cwd().join(&path);
                if editor_sender
                    .try_send((absolute, results.read().len()))
                    .is_err()
                {
                    pending_action.set(Some(QuickOpenAction::Done));
                }
            },
            on_tab: Some(PickerAction {
                action: "mention".to_string(),
                handler: Handler::from(move |path: String| handle_insert(path, true)),
            }),
            on_shift_tab: Some(PickerAction {
                action: "insert path".to_string(),
                handler: Handler::from(move |path: String| handle_insert(path, false)),
            }),
            on_cancel: move |_| {
                let mut pending_action = pending_action;
                pending_action.set(Some(QuickOpenAction::Done));
            },
            // CC `:156`.
            empty_message: Some(FuzzyPickerEmptyMessage::FromQuery(Handler::from(|q: String| {
                if q.is_empty() {
                    "Start typing to search…".to_string()
                } else {
                    "No matching files".to_string()
                }
            }))),
            select_action: Some("open in editor".to_string()),
            // CC `:158-162`.
            render_item: move |(path, is_focused): (String, bool)| {
                element! {
                    Text(
                        content: truncate_path_middle(&path, max_path_width),
                        color: is_focused.then_some(theme.suggestion),
                    )
                }
                .into_any()
            },
            // CC `:163-179`.
            render_preview: Some(Handler::from(move |path: String| {
                let Some(preview) = current_preview.clone() else {
                    return element! {
                        LoadingState(message: "Loading preview…".to_string(), dim_color: true)
                    }
                    .into_any();
                };
                let loading = if preview.path != path { " · loading…" } else { "" };
                let query = current_query.clone();
                element! {
                    Fragment {
                        Text(
                            content: format!("{}{loading}", truncate_path_middle(&path, preview_width)),
                            color: theme.inactive,
                        )
                        #(preview.content.split('\n').enumerate().map(|(i, line)| element! {
                            Text(
                                key: i,
                                segments: Some(highlight_match(&truncate_to_width(line, preview_width), &query)),
                            )
                        }))
                    }
                }
                .into_any()
            })),
        )
    }
}
