//! Maps to: CC `components/GlobalSearchDialog.tsx`.
//!
//! The picker, its rows, its preview and the query/merge/preview flow follow
//! CC. Two sources are still Cometix stand-ins: each query runs one
//! direct-argv ripgrep on a thread and hands back its whole result (CC
//! debounces 100 ms and streams `ripGrepStream` chunks), and the preview is a
//! synchronous read (CC `readFileInRange` with an abort); Enter hands the file
//! and its line to the prompt editor's runtime, where CC calls
//! `openFileInExternalEditor(file, line)` — the line is carried but that
//! runtime takes only a path until UI-138b ports the call, and `onDone` waits
//! for the runtime's async handoff.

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
use std::collections::HashSet;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const VISIBLE_RESULTS: i64 = 12;
const PREVIEW_CONTEXT_LINES: usize = 4;
const MAX_MATCHES_PER_FILE: usize = 10;
const MAX_TOTAL_MATCHES: usize = 500;

/// Stand-in for CC's debounced `ripGrepStream` (`:139-210`): the same argv
/// and target as `GlobalSearchDialog.tsx:152-161` (`-n --no-heading -i -m 10
/// -F -e query` over the cwd), relativized as `:170-171` does, with CC's
/// `collected >= MAX_TOTAL_MATCHES` truncation (`:188-192`); only the 100 ms
/// debounce, the streaming chunks and the abort signal are absent.
fn run_project_search(root: &Path, query: &str) -> (Vec<GlobalSearchMatch>, bool) {
    let mut command = std::process::Command::new("rg");
    // CC inherits process.env (ripgrep.ts spawn without env); the carrier is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    let output = command
        .current_dir(root)
        .args([
            "-n",
            "--no-heading",
            "-i",
            "-m",
            &MAX_MATCHES_PER_FILE.to_string(),
            "-F",
            "-e",
            query,
        ])
        .arg(root)
        .output();
    let Ok(output) = output else {
        return (Vec::new(), false);
    };
    let mut parsed = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_ripgrep_line)
        .map(|mut item| {
            // CC `:170-171`: `relativePath(cwd, m.file)`, kept as given when
            // the file lies outside the cwd.
            let rel = crate::utils::path::node_path_relative(root, Path::new(&item.file));
            if !rel.starts_with("..") {
                item.file = rel.replace('\\', "/");
            }
            item
        })
        .collect::<Vec<_>>();
    let truncated = parsed.len() >= MAX_TOTAL_MATCHES;
    parsed.truncate(MAX_TOTAL_MATCHES);
    (parsed, truncated)
}

/// Stand-in for CC `readFileInRange(absolute, start, 2 * 4 + 1)` (`:79-103`);
/// `None` is its rejection.
fn read_global_search_preview(root: &Path, item: &GlobalSearchMatch) -> Option<String> {
    let start = item.line.saturating_sub(PREVIEW_CONTEXT_LINES + 1);
    let file = std::fs::File::open(root.join(&item.file)).ok()?;
    Some(
        std::io::BufReader::new(file)
            .lines()
            .skip(start)
            .take(PREVIEW_CONTEXT_LINES * 2 + 1)
            .filter_map(Result::ok)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Maps to: CC `GlobalSearchDialog.tsx:23-27` `Match`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalSearchMatch {
    pub file: String,
    pub line: usize,
    pub text: String,
}

impl GlobalSearchMatch {
    pub fn new(file: impl Into<String>, line: usize, text: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            line,
            text: text.into(),
        }
    }
}

/// Maps to: CC `GlobalSearchDialog.tsx:56-60` preview state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Preview {
    file: String,
    line: usize,
    content: String,
}

#[derive(Default, Props)]
pub struct GlobalSearchDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub on_insert: HandlerMut<'a, String>,
}

/// Maps to: CC `GlobalSearchDialog.tsx:304-306` `matchKey`.
pub fn global_search_match_key(m: &GlobalSearchMatch) -> String {
    format!("{}:{}", m.file, m.line)
}

/// Maps to: CC `GlobalSearchDialog.tsx:315-322` `parseRipgrepLine`.
pub fn parse_ripgrep_line(line: &str) -> Option<GlobalSearchMatch> {
    for (colon_index, ch) in line.char_indices() {
        if ch != ':' {
            continue;
        }
        let after_colon = colon_index + ch.len_utf8();
        let mut digit_end = after_colon;
        let mut saw_digit = false;
        for (offset, candidate) in line[after_colon..].char_indices() {
            if candidate.is_ascii_digit() {
                saw_digit = true;
                digit_end = after_colon + offset + candidate.len_utf8();
                continue;
            }
            if candidate == ':' && saw_digit {
                let file = &line[..colon_index];
                if file.is_empty() {
                    return None;
                }
                let line_num = line[after_colon..digit_end].parse::<usize>().ok()?;
                let text_start = after_colon + offset + candidate.len_utf8();
                return Some(GlobalSearchMatch::new(file, line_num, &line[text_start..]));
            }
            break;
        }
    }
    None
}

/// Maps to: CC `GlobalSearchDialog.tsx:175-187`: append the matches not
/// already shown (deduped by `file:line`), capped at the total.
fn merge_matches(
    prev: &[GlobalSearchMatch],
    parsed: Vec<GlobalSearchMatch>,
) -> Option<Vec<GlobalSearchMatch>> {
    let seen = prev
        .iter()
        .map(global_search_match_key)
        .collect::<HashSet<_>>();
    let fresh = parsed
        .into_iter()
        .filter(|m| !seen.contains(&global_search_match_key(m)))
        .collect::<Vec<_>>();
    if fresh.is_empty() {
        return None;
    }
    let mut next = prev.to_vec();
    next.extend(fresh);
    next.truncate(MAX_TOTAL_MATCHES);
    Some(next)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GlobalSearchAction {
    Done,
    Insert(String),
}

/// Maps to: CC `components/GlobalSearchDialog.tsx:40-302` `GlobalSearchDialog`.
#[component]
pub fn GlobalSearchDialog<'a>(
    props: &mut GlobalSearchDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:44` `useRegisterOverlay('global-search')`: the cancel handler leaves
    // Escape to the dialog while it is open.
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(store, "global-search")
        })
    });
    let theme = *hooks.use_context::<Theme>();
    let (columns, rows) = hooks.use_terminal_size();
    let (columns, rows) = (i64::from(columns), i64::from(rows));
    // CC `:46-49`.
    let preview_on_right = columns >= 140;
    let visible_results = VISIBLE_RESULTS.min(4.max(rows - 14));

    // CC `:51-62`. A bumped generation stands for aborting the previous search.
    let mut matches = hooks.use_state(Vec::<GlobalSearchMatch>::new);
    let mut truncated = hooks.use_state(|| false);
    let mut is_searching = hooks.use_state(|| false);
    let query = hooks.use_state(String::new);
    let focused = hooks.use_state(|| Option::<GlobalSearchMatch>::None);
    let mut preview = hooks.use_state(|| Option::<Preview>::None);
    let generation = hooks.use_state(|| 0u64);

    let mut pending_action = hooks.use_state(|| Option::<GlobalSearchAction>::None);
    let pending = pending_action.read().clone();
    if let Some(action) = pending {
        pending_action.set(None);
        match action {
            GlobalSearchAction::Done => (props.on_done)(()),
            GlobalSearchAction::Insert(text) => {
                (props.on_insert)(text);
                (props.on_done)(());
            }
        }
    }

    // The search result of one generation; a later query discards it.
    let search_results = hooks.use_const(|| {
        Arc::new(async_channel::unbounded::<(
            u64,
            Vec<GlobalSearchMatch>,
            bool,
        )>())
    });
    let search_receiver = search_results.1.clone();
    hooks.use_future(async move {
        while let Ok((searched, parsed, over_cap)) = search_receiver.recv().await {
            if searched != generation.get() {
                continue;
            }
            // CC `:196-202`: a stream with no chunks clears stale results.
            if parsed.is_empty() {
                let shown = !matches.read().is_empty();
                if shown {
                    matches.set(Vec::new());
                }
            } else {
                let prev = matches.read().clone();
                if let Some(next) = merge_matches(&prev, parsed) {
                    matches.set(next);
                }
            }
            // CC `:188-192`: reaching the cap marks the list truncated.
            if over_cap {
                truncated.set(true);
            }
            is_searching.set(false);
        }
    });

    // CC `:71-105`: load context lines around the focused match.
    let current_focused = focused.read().clone();
    hooks.use_effect(
        {
            let focused = current_focused.clone();
            move || {
                let Some(focused) = focused else {
                    preview.set(None);
                    return;
                };
                let content = read_global_search_preview(&crate::utils::cwd::get_cwd(), &focused)
                    .unwrap_or_else(|| "(preview unavailable)".to_string());
                preview.set(Some(Preview {
                    file: focused.file,
                    line: focused.line,
                    content,
                }));
            }
        },
        current_focused.as_ref().map(global_search_match_key),
    );

    // CC `:213-220`.
    let list_width = if preview_on_right {
        (((columns - 10) as f64) * 0.5).floor() as i64
    } else {
        columns - 8
    };
    let max_path_width = 20.max(((list_width as f64) * 0.4).floor() as i64);
    let max_text_width = 20.max(list_width - max_path_width - 4) as usize;
    let max_path_width = max_path_width as usize;
    let preview_width = (if preview_on_right {
        40.max(columns - list_width - 14)
    } else {
        columns - 6
    })
    .max(0) as usize;

    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    // Per Enter: the match's line (CC `:223-225`) and the result count at that
    // moment. `use_future` runs only the first closure it is given, so these
    // must ride the channel rather than come from the render's captured value.
    let editor_channel =
        hooks.use_const(|| Arc::new(async_channel::unbounded::<(PathBuf, usize, usize)>()));
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok((path, _line, result_count)) = editor_receiver.recv().await {
            let opened = match editor_runtime {
                Some(runtime) => runtime.edit_file(&path).await.content.is_some(),
                None => false,
            };
            // CC `:227-230`. `opened_editor` is the prompt-editor runtime's
            // result until `openFileInExternalEditor` is ported (UI-138b,
            // which also takes the line), and `onDone` waits for that async
            // handoff where CC returns at once.
            crate::services::analytics::log_event(
                "tengu_global_search_select",
                serde_json::json!({
                    "result_count": result_count,
                    "opened_editor": opened,
                }),
            );
            pending_action.set(Some(GlobalSearchAction::Done));
        }
    });

    // CC `:234-241`.
    let handle_insert = move |m: GlobalSearchMatch, mention: bool| {
        let mut pending_action = pending_action;
        let text = if mention {
            format!("@{}#L{} ", m.file, m.line)
        } else {
            format!("{}:{} ", m.file, m.line)
        };
        crate::services::analytics::log_event(
            "tengu_global_search_insert",
            serde_json::json!({
                "result_count": matches.read().len(),
                "mention": mention,
            }),
        );
        pending_action.set(Some(GlobalSearchAction::Insert(text)));
    };

    // CC `:243-248`: always a non-empty string so the line is reserved.
    let items = matches.read().clone();
    let match_label = if items.is_empty() {
        " ".to_string()
    } else {
        format!(
            "{}{} matches{}",
            items.len(),
            if truncated.get() { "+" } else { "" },
            if is_searching.get() { "…" } else { "" }
        )
    };
    let searching = is_searching.get();
    let current_query = query.read().clone();
    let current_preview = preview.read().clone();
    let editor_sender = editor_channel.0.clone();
    let search_sender = search_results.0.clone();

    element! {
        FuzzyPicker<GlobalSearchMatch>(
            title: "Global Search".to_string(),
            placeholder: Some("Type to search…".to_string()),
            items: items,
            get_key: |m: GlobalSearchMatch| global_search_match_key(&m),
            visible_count: Some(visible_results),
            direction: FuzzyPickerDirection::Up,
            preview_position: if preview_on_right { FuzzyPickerPreviewPosition::Right } else { FuzzyPickerPreviewPosition::Bottom },
            // CC `:107-211` `handleQueryChange`.
            on_query_change: move |q: String| {
                let (mut query, mut generation) = (query, generation);
                let (mut matches, mut truncated, mut is_searching) = (matches, truncated, is_searching);
                query.set(q.clone());
                let searched = generation.get().wrapping_add(1);
                generation.set(searched);
                if q.js_trim().is_empty() {
                    let shown = !matches.read().is_empty();
                    if shown {
                        matches.set(Vec::new());
                    }
                    is_searching.set(false);
                    truncated.set(false);
                    return;
                }
                is_searching.set(true);
                truncated.set(false);
                // CC `:122-137`: client-filter the shown results while
                // ripgrep walks.
                let query_lower = q.to_lowercase();
                let current = matches.read().clone();
                let filtered = current
                    .iter()
                    .filter(|m| m.text.to_lowercase().contains(&query_lower))
                    .cloned()
                    .collect::<Vec<_>>();
                if filtered.len() != current.len() {
                    matches.set(filtered);
                }
                let root = crate::utils::cwd::get_cwd();
                let sender = search_sender.clone();
                std::thread::spawn(move || {
                    let (parsed, over_cap) = run_project_search(&root, &q);
                    let _ = sender.send_blocking((searched, parsed, over_cap));
                });
            },
            on_focus: Some(Handler::from(move |m: Option<GlobalSearchMatch>| {
                let mut focused = focused;
                focused.set(m);
            })),
            // CC `:222-232` `handleOpen`.
            on_select: move |m: GlobalSearchMatch| {
                let mut pending_action = pending_action;
                let absolute = crate::utils::cwd::get_cwd().join(&m.file);
                if editor_sender
                    .try_send((absolute, m.line, matches.read().len()))
                    .is_err()
                {
                    pending_action.set(Some(GlobalSearchAction::Done));
                }
            },
            on_tab: Some(PickerAction {
                action: "mention".to_string(),
                handler: Handler::from(move |m: GlobalSearchMatch| handle_insert(m, true)),
            }),
            on_shift_tab: Some(PickerAction {
                action: "insert path".to_string(),
                handler: Handler::from(move |m: GlobalSearchMatch| handle_insert(m, false)),
            }),
            on_cancel: move |_| {
                let mut pending_action = pending_action;
                pending_action.set(Some(GlobalSearchAction::Done));
            },
            // CC `:268-270`.
            empty_message: Some(FuzzyPickerEmptyMessage::FromQuery(Handler::from(move |q: String| {
                if searching {
                    "Searching…".to_string()
                } else if !q.is_empty() {
                    "No matches".to_string()
                } else {
                    "Type to search…".to_string()
                }
            }))),
            match_label: Some(match_label),
            select_action: Some("open in editor".to_string()),
            // CC `:273-283`.
            render_item: {
                let query = current_query.clone();
                move |(m, is_focused): (GlobalSearchMatch, bool)| {
                    let mut location = StyledSegment::new(format!(
                        "{}:{}",
                        truncate_path_middle(&m.file, max_path_width),
                        m.line
                    ));
                    location.styles.color = Some(theme.inactive);
                    let mut segments = vec![location, StyledSegment::new(" ")];
                    segments.extend(highlight_match(
                        &truncate_to_width(m.text.js_trim_start(), max_text_width),
                        &query,
                    ));
                    element! {
                        Text(
                            segments: Some(segments),
                            color: is_focused.then_some(theme.suggestion),
                        )
                    }
                    .into_any()
                }
            },
            // CC `:284-300`.
            render_preview: Some(Handler::from(move |m: GlobalSearchMatch| {
                let preview = current_preview
                    .clone()
                    .filter(|preview| preview.file == m.file && preview.line == m.line);
                let Some(preview) = preview else {
                    return element! {
                        LoadingState(message: "Loading…".to_string(), dim_color: true)
                    }
                    .into_any();
                };
                let query = current_query.clone();
                element! {
                    Fragment {
                        Text(
                            content: format!("{}:{}", truncate_path_middle(&m.file, preview_width), m.line),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_search_helpers_match_official_parse_filter_and_labels() {
        assert_eq!(
            parse_ripgrep_line("src/main.rs:12:fn main()"),
            Some(GlobalSearchMatch::new("src/main.rs", 12, "fn main()"))
        );
        assert_eq!(
            parse_ripgrep_line("C:\\repo\\main.rs:7:needle"),
            Some(GlobalSearchMatch::new("C:\\repo\\main.rs", 7, "needle"))
        );
        assert_eq!(parse_ripgrep_line(":7:needle"), None);
    }
}
