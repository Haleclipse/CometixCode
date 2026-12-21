//! Maps to: CC `components/LogSelector.tsx`.
//! This is the `/resume` session selector shell. It owns LogSelector-level
//! state (view mode, search query, focused index, visible window) and delegates
//! row rendering to `CustomSelect/Select` + `design-system/ListItem`, matching
//! the official component split instead of hand-rendering a bespoke list.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::divider::Divider;
use crate::components::search_box::SearchBox;
use crate::components::session_preview::SessionPreview;
use crate::components::tag_tabs::TagTabs;
use crate::hooks::use_double_press::use_double_press;
use crate::hooks::use_search_input::use_search_input;
use crate::types::logs::LogOption;
use crate::utils::format::format_log_metadata;
use crate::utils::fuse::{BitapSearch, FuseKey, FuseOptions};
use crate::utils::log::get_log_display_title;
use crate::utils::process_env::JsTruthy;
use crate::utils::session_storage::get_session_id_from_log;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const ALL_TAG_LABEL: &str = "All";
const AGENTIC_SEARCH_OPTION_LABEL: &str = "Search deeply using Claude →";
const AGENTIC_SEARCH_READONLY_NOTICE: &str =
    "Agentic search is unavailable in Cometix UI-only mode.";
// CC `LogSelector.tsx:74-79`.
const DEEP_SEARCH_MAX_MESSAGES: usize = 2000;
const DEEP_SEARCH_CROP_SIZE: usize = 1000;
const DEEP_SEARCH_MAX_TEXT_LENGTH: usize = 50_000;
const DEEP_SEARCH_SNIPPET_CONTEXT_CHARS: usize = 50;
/// CC `:262-266`: the deep search waits this long after typing stops.
const DEEP_SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);
const FUSE_LIKE_THRESHOLD: f64 = 0.3;
const DATE_TIE_THRESHOLD_MS: u128 = 60 * 1000;

#[derive(Default, Props)]
pub struct LogSelectorProps<'a> {
    pub logs: Vec<LogOption>,
    pub max_height: usize,
    pub force_width: Option<usize>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub on_select: HandlerMut<'a, LogOption>,
    /// Maps to: CC `LogSelectorProps.onLogsChanged`.
    pub on_logs_changed: HandlerMut<'a, ()>,
    /// Maps to: CC `LogSelectorProps.initialSearchQuery`.
    pub initial_search_query: Option<String>,
    pub show_all_projects: bool,
    /// Maps to: CC `LogSelectorProps.onLoadMore`.
    pub on_load_more: HandlerMut<'a, usize>,
    pub on_toggle_all_projects: HandlerMut<'a, ()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    List,
    Search,
    Preview,
    Rename,
}

#[derive(Clone, Debug)]
struct LogDisplayRow {
    log: LogOption,
    label: String,
    description: Option<String>,
    value: String,
    group_session_id: String,
    has_children: bool,
    is_group_parent: bool,
    is_child: bool,
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }

    let mut width = 0usize;
    let mut result = String::new();
    for grapheme in text.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme).max(1);
        if width + grapheme_width > max_width - 1 {
            break;
        }
        result.push_str(grapheme);
        width += grapheme_width;
    }
    result.push('…');
    result
}

/// CC `LogSelector.tsx:64-67`: `text.replace(/\s+/g, ' ').trim()`, JS `\s`.
fn normalize_and_truncate_to_width(text: &str, max_width: usize) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if crate::utils::string_utils::is_js_whitespace(ch) {
            if !in_space {
                normalized.push(' ');
            }
            in_space = true;
        } else {
            normalized.push(ch);
            in_space = false;
        }
    }
    truncate_to_width(normalized.js_trim(), max_width)
}

fn build_log_label(log: &LogOption, max_label_width: usize) -> String {
    let sidechain_suffix = if log.is_sidechain { " (sidechain)" } else { "" };
    let suffix_width = UnicodeWidthStr::width(sidechain_suffix);
    let title = normalize_and_truncate_to_width(
        &get_log_display_title(log, None),
        max_label_width.saturating_sub(suffix_width).max(1),
    );
    format!("{title}{sidechain_suffix}")
}

fn build_log_metadata(log: &LogOption, show_project_path: bool) -> String {
    // The metadata field is the source `utils/format.ts#formatLogMetadata`
    // owner.  LogSelector only appends its view-specific project path.
    let mut metadata = format_log_metadata(
        log.modified,
        Some(log.message_count),
        log.file_size,
        log.git_branch.as_deref(),
        log.tag.as_deref(),
        log.agent_setting.as_deref(),
        log.pr_number,
        log.pr_repository.as_deref(),
    );
    if show_project_path {
        if let Some(project_path) = log.project_path.as_deref().filter(|s| !s.is_empty()) {
            if !metadata.is_empty() {
                metadata.push_str(" · ");
            }
            metadata.push_str(project_path);
        }
    }
    metadata
}

/// A log's identity in CC's `snippets` map, a `Map<LogOption, Snippet>` keyed
/// by the object (`:472-506`): its session file, which every listed log has.
fn log_snippet_key(log: &LogOption) -> Option<String> {
    log.full_path
        .as_ref()
        .map(|path| path.display().to_string())
}

/// One `fuseIndex.search` result as CC keeps it (`:451-455`): the log and
/// its score.
#[derive(Clone, Debug)]
struct DeepSearchResult {
    log: LogOption,
    score: f64,
}

/// CC's `deepSearchResults` state (`:270-274`): the results and the query
/// they answer, with each result's unstyled snippet by log. CC derives the
/// snippets in a memo over the results and the debounced query (`:472-506`),
/// which are exactly what this value holds, so they are taken once, when the
/// search runs; only the warning colour is applied at render.
#[derive(Debug)]
struct DeepSearchResults {
    results: Vec<DeepSearchResult>,
    query: String,
    snippets: HashMap<String, Snippet>,
}

fn build_log_metadata_with_deep_snippet(
    log: &LogOption,
    show_project_path: bool,
    is_child: bool,
    snippets: Option<&HashMap<String, Snippet>>,
    highlight: Color,
) -> String {
    let metadata = build_log_metadata(log, show_project_path);
    // `snippets.get(log)` and `formatSnippet` (`:535-537`, `:558-560`).
    let snippet = snippets
        .zip(log_snippet_key(log))
        .and_then(|(snippets, key)| snippets.get(&key))
        .map(|snippet| format_snippet(snippet, highlight));
    match (snippet, is_child) {
        (Some(snippet), true) => format!("    {metadata}\n      {snippet}"),
        (Some(snippet), false) => format!("{metadata}\n  {snippet}"),
        (None, true) => format!("    {metadata}"),
        (None, false) => metadata,
    }
}

fn build_grouped_log_label(
    log: &LogOption,
    max_label_width: usize,
    is_child: bool,
    fork_count: usize,
    is_expanded: bool,
) -> String {
    if is_child {
        let prefix = "  ▸ ";
        let label = build_log_label(log, max_label_width.saturating_sub(4).max(1));
        return format!("{prefix}{label}");
    }

    let prefix = if fork_count > 0 {
        if is_expanded { "▼ " } else { "▶ " }
    } else {
        ""
    };
    let suffix = if fork_count > 0 {
        format!(
            " (+{fork_count} other {})",
            if fork_count == 1 {
                "session"
            } else {
                "sessions"
            }
        )
    } else {
        String::new()
    };
    let reserved_width = UnicodeWidthStr::width(prefix) + UnicodeWidthStr::width(suffix.as_str());
    let label = build_log_label(log, max_label_width.saturating_sub(reserved_width).max(1));
    format!("{prefix}{label}{suffix}")
}

fn is_group_expanded(group_id: &str, expanded_group_session_ids: &[String]) -> bool {
    expanded_group_session_ids.iter().any(|id| id == group_id)
}

fn group_log_rows(
    logs: &[LogOption],
    max_label_width: usize,
    show_project_path: bool,
    expanded_group_session_ids: &[String],
    expand_all_groups: bool,
    snippets: Option<&HashMap<String, Snippet>>,
    highlight: Color,
) -> Vec<LogDisplayRow> {
    let mut groups: Vec<(String, Vec<(usize, LogOption)>)> = Vec::new();
    for (index, log) in logs.iter().cloned().enumerate() {
        // CC `groupLogsBySessionId` (`LogSelector.tsx:1408-1423`): a log
        // without a session ID joins no group and is not shown.
        let Some(log_session_id) = get_session_id_from_log(&log).truthy() else {
            continue;
        };
        if let Some((_, group_logs)) = groups
            .iter_mut()
            .find(|(session_id, _)| *session_id == log_session_id)
        {
            group_logs.push((index, log));
        } else {
            groups.push((log_session_id, vec![(index, log)]));
        }
    }

    for (_, group_logs) in groups.iter_mut() {
        group_logs.sort_by(|(_, a), (_, b)| b.modified.cmp(&a.modified));
    }
    groups.sort_by(|(_, a), (_, b)| b[0].1.modified.cmp(&a[0].1.modified));

    let mut rows = Vec::new();
    for (session_id, group_logs) in groups {
        let fork_count = group_logs.len().saturating_sub(1);
        let (parent_original_index, parent_log) = group_logs[0].clone();
        let parent_description = build_log_metadata_with_deep_snippet(
            &parent_log,
            show_project_path,
            false,
            snippets,
            highlight,
        );
        let parent_is_expanded = fork_count > 0
            && (expand_all_groups || is_group_expanded(&session_id, expanded_group_session_ids));
        let parent_label = build_grouped_log_label(
            &parent_log,
            max_label_width,
            false,
            fork_count,
            parent_is_expanded,
        );
        rows.push(LogDisplayRow {
            log: parent_log,
            label: parent_label,
            description: Some(parent_description),
            value: format!("{parent_original_index}"),
            group_session_id: session_id.clone(),
            has_children: fork_count > 0,
            is_group_parent: true,
            is_child: false,
        });

        if fork_count == 0
            || !(expand_all_groups || is_group_expanded(&session_id, expanded_group_session_ids))
        {
            continue;
        }

        for (child_original_index, child_log) in group_logs.into_iter().skip(1) {
            let child_description = build_log_metadata_with_deep_snippet(
                &child_log,
                show_project_path,
                true,
                snippets,
                highlight,
            );
            let child_label = build_grouped_log_label(&child_log, max_label_width, true, 0, false);
            rows.push(LogDisplayRow {
                log: child_log,
                label: child_label,
                description: Some(child_description),
                value: format!("{child_original_index}"),
                group_session_id: session_id.clone(),
                has_children: true,
                is_group_parent: false,
                is_child: true,
            });
        }
    }
    rows
}

fn expand_collapse_hint(
    row: Option<&LogDisplayRow>,
    expanded_group_session_ids: &[String],
) -> Option<&'static str> {
    let row = row?;
    if !row.has_children {
        return None;
    }
    if row.is_child {
        return Some("← to collapse");
    }
    if is_group_expanded(&row.group_session_id, expanded_group_session_ids) {
        Some("← to collapse")
    } else {
        Some("→ to expand")
    }
}

fn log_matches_query(log: &LogOption, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let pr_info = log
        .pr_number
        .map(|number| {
            format!(
                "pr #{number} {}",
                log.pr_repository.as_deref().unwrap_or("")
            )
        })
        .unwrap_or_default()
        .to_lowercase();

    get_log_display_title(log, None)
        .to_lowercase()
        .contains(query_lower)
        || log
            .git_branch
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains(query_lower)
        || log
            .tag
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains(query_lower)
        || pr_info.contains(query_lower)
}

/// Maps to: CC `LogSelector.tsx:1342-1370` `extractSearchableText`: the text
/// of a user or assistant message — a string content as it is, an array's
/// string blocks and `text` strings joined by spaces, empty ones dropped —
/// and nothing for thinking blocks, tool names or other message types.
fn extract_searchable_text(message: &serde_json::Value) -> String {
    if !matches!(
        message.get("type").and_then(|value| value.as_str()),
        Some("user" | "assistant")
    ) {
        return String::new();
    }
    match message
        .get("message")
        .and_then(|inner| inner.get("content"))
    {
        Some(serde_json::Value::String(content)) => content.clone(),
        Some(serde_json::Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| match block {
                serde_json::Value::String(text) => Some(text.as_str()),
                _ => block.get("text").and_then(|value| value.as_str()),
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// Maps to: CC `LogSelector.tsx:1377-1406` `buildSearchableText`: the
/// metadata (`PR #<n>` between the tag and the repository) and the text of
/// `log.messages` — the first and last `DEEP_SEARCH_CROP_SIZE` past
/// `DEEP_SEARCH_MAX_MESSAGES` — trimmed but with its whitespace kept (Fuse's
/// field norm counts runs split on `' '` alone), then cut with
/// `slice(0, DEEP_SEARCH_MAX_TEXT_LENGTH)` in UTF-16 units. `/resume` lists
/// lite logs whose `messages` are empty (`enrichLog` keeps them,
/// `sessionStorage.ts:5027-5043`), so there the text is the metadata alone,
/// as in CC; nothing reads the session file.
fn build_searchable_text(log: &LogOption) -> String {
    // CC `log.prNumber ? \`PR #${log.prNumber}\` : undefined`.
    let pr_number = log
        .pr_number
        .filter(|number| *number != 0)
        .map(|number| format!("PR #{number}"));
    let metadata = [
        log.custom_title.as_deref(),
        log.summary.as_deref(),
        Some(log.first_prompt.as_str()),
        log.git_branch.as_deref(),
        log.tag.as_deref(),
        pr_number.as_deref(),
        log.pr_repository.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    let searchable_messages: Vec<&serde_json::Value> =
        if log.messages.len() <= DEEP_SEARCH_MAX_MESSAGES {
            log.messages.iter().collect()
        } else {
            log.messages[..DEEP_SEARCH_CROP_SIZE]
                .iter()
                .chain(&log.messages[log.messages.len() - DEEP_SEARCH_CROP_SIZE..])
                .collect()
        };
    let message_text = searchable_messages
        .into_iter()
        .map(extract_searchable_text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let full_text = format!("{metadata} {message_text}");
    let full_text = full_text.js_trim();
    if full_text.encode_utf16().count() <= DEEP_SEARCH_MAX_TEXT_LENGTH {
        return full_text.to_string();
    }
    let units = full_text
        .encode_utf16()
        .take(DEEP_SEARCH_MAX_TEXT_LENGTH)
        .collect::<Vec<_>>();
    String::from_utf16_lossy(&units)
}

/// Maps to: CC `LogSelector.tsx:81` `Snippet`.
#[derive(Clone, Debug, PartialEq)]
struct Snippet {
    before: String,
    matched: String,
    after: String,
}

/// JS `/\s+/g` replaced by one space.
fn collapse_js_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if crate::utils::string_utils::is_js_whitespace(ch) {
            if !in_run {
                collapsed.push(' ');
            }
            in_run = true;
        } else {
            collapsed.push(ch);
            in_run = false;
        }
    }
    collapsed
}

/// Maps to: CC `LogSelector.tsx:90-119` `extractSnippet`: the first
/// case-insensitive occurrence of the query, by `indexOf` alone — a Fuse hit
/// that is not literal gets no snippet ("this may miss some fuzzy matches") —
/// with `context_chars` around it. As in JS, the positions are UTF-16 units of
/// the lowercased text applied to the original, and the match runs for the
/// query's own length.
fn extract_snippet(text: &str, query: &str, context_chars: usize) -> Option<Snippet> {
    let lower = text.to_lowercase().encode_utf16().collect::<Vec<_>>();
    let query_lower = query.to_lowercase().encode_utf16().collect::<Vec<_>>();
    let match_index = crate::utils::string_utils::utf16_index_of(&lower, &query_lower, 0)?;

    let units = text.encode_utf16().collect::<Vec<_>>();
    let slice = |start: usize, end: usize| {
        let start = start.min(units.len());
        let end = end.min(units.len()).max(start);
        String::from_utf16_lossy(&units[start..end])
    };
    let match_end = match_index + query.encode_utf16().count();
    let snippet_start = match_index.saturating_sub(context_chars);
    let snippet_end = units.len().min(match_end + context_chars);

    let before_raw = slice(snippet_start, match_index);
    let match_text = slice(match_index, match_end);
    let after_raw = slice(match_end, snippet_end);

    let mut before = String::new();
    if snippet_start > 0 {
        before.push('…');
    }
    before.push_str(collapse_js_whitespace(&before_raw).js_trim_start());
    let mut after = collapse_js_whitespace(&after_raw).js_trim_end().to_string();
    if snippet_end < units.len() {
        after.push('…');
    }
    Some(Snippet {
        before,
        matched: match_text.js_trim().to_string(),
        after,
    })
}

/// Maps to: CC `LogSelector.tsx:83-88` `formatSnippet` with the component's
/// `highlightColor` (`:197-200`, `applyColor(text, theme.warning)`):
/// `chalk.dim` around the context — a real SGR 2 in the string — and the
/// warning colour on the match.
fn format_snippet(snippet: &Snippet, highlight: Color) -> String {
    // Chalk styles an empty string as an empty string.
    let dim = |text: &str| {
        if text.is_empty() {
            String::new()
        } else {
            chalk::Chalk::new().dim().apply(text)
        }
    };
    let highlighted = if snippet.matched.is_empty() {
        String::new()
    } else {
        crate::components::design_system::color::colorize(
            &snippet.matched,
            Some(highlight),
            crate::components::design_system::color::ColorType::Foreground,
        )
    };
    format!(
        "{}{highlighted}{}",
        dim(&snippet.before),
        dim(&snippet.after)
    )
}

/// Maps to: CC `LogSelector.tsx:301-306`
/// `new Fuse(logsWithText, { keys: ['searchableText'], threshold,
/// ignoreLocation: true, includeScore: true })`.
///
/// One `searchableText` key, but the result still goes through Fuse's
/// `computeScore`: `createKey` gives the bare name weight 1, so the field
/// score is raised to its field-length norm and a whole-field 0 becomes
/// `EPSILON`. A long text's hit therefore counts for less than the same hit
/// in a short one, which is what orders results inside the one-minute window
/// (`:439-447`). The query goes in as typed, as CC hands
/// `debouncedDeepSearchQuery` to `fuseIndex.search` (`:435`). Fuse itself is
/// ported in `utils/fuse.rs`, shared with the other two sites that import it
/// in CC.
fn fuse_score(text: &str, query: &str) -> Option<f64> {
    BitapSearch::new(
        query,
        FuseOptions {
            threshold: FUSE_LIKE_THRESHOLD,
            // `ignoreLocation: true` here, unlike the other two sites: a hit
            // anywhere in the text counts, so `location` / `distance` drop
            // out of the score entirely.
            ignore_location: true,
            ..FuseOptions::default()
        },
    )
    .compute_score(&[FuseKey::new(text, 1.0)])
}

fn sort_deep_search_results(results: &mut Vec<DeepSearchResult>) {
    // The sort moves light keys — index, score, date — and the results follow
    // once at the end, so a log is never copied by the merge sort.
    let mut keys = results
        .iter()
        .enumerate()
        .map(|(index, result)| (index, result.score, result.log.modified))
        .collect::<Vec<_>>();
    // `fuseIndex.search` hands its results over already sorted by Fuse's
    // default `sortFn` (`fuse.mjs:236-237`, :1587-1588): ascending score, then
    // ascending index. The results are collected in index order, so a stable
    // sort by score is that order.
    keys.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
    // CC `LogSelector.tsx:439-447` — the `> DATE_TIE_THRESHOLD_MS` gate is not
    // a total order (a≈b, b≈c but a̸≈c across the window). Kept verbatim, so
    // the sort goes through the non-validating JS-sort primitive; `sort_by`
    // panics on comparators like this (see `utils/js_sort.rs`; mirror PR #7).
    // Equal scores inside the window compare as 0 and keep Fuse's order.
    crate::utils::js_sort::sort_by(&mut keys, |a, b| {
        let (a_modified, b_modified) = (a.2, b.2);
        let date_diff_ms = if a_modified >= b_modified {
            a_modified
                .duration_since(b_modified)
                .map(|duration| duration.as_millis())
                .unwrap_or(0)
        } else {
            b_modified
                .duration_since(a_modified)
                .map(|duration| duration.as_millis())
                .unwrap_or(0)
        };

        if date_diff_ms > DATE_TIE_THRESHOLD_MS {
            return b_modified.cmp(&a_modified);
        }

        a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal)
    });
    let mut slots = std::mem::take(results)
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    *results = keys
        .into_iter()
        .filter_map(|(index, _, _)| slots[index].take())
        .collect();
}

/// Maps to: CC `LogSelector.tsx:285-307` and `:420-447` — the Fuse index over
/// every log that has searchable text (`.filter(item => item.searchableText)`),
/// not the tag, branch or worktree view of them, searched with the query as
/// typed and ordered newest first with the score deciding within a minute —
/// and the snippets of `:484-496`, taken from each result's text here.
fn deep_search(logs: &[LogOption], query: &str) -> DeepSearchResults {
    let mut snippets = HashMap::new();
    let mut results = logs
        .iter()
        .filter_map(|log| {
            let searchable_text = build_searchable_text(log);
            if searchable_text.is_empty() {
                return None;
            }
            let score = fuse_score(&searchable_text, query)?;
            let snippet =
                extract_snippet(&searchable_text, query, DEEP_SEARCH_SNIPPET_CONTEXT_CHARS);
            if let (Some(snippet), Some(key)) = (snippet, log_snippet_key(log)) {
                snippets.insert(key, snippet);
            }
            Some(DeepSearchResult {
                log: log.clone(),
                score,
            })
        })
        .collect::<Vec<_>>();
    sort_deep_search_results(&mut results);
    DeepSearchResults {
        results,
        query: query.to_string(),
        snippets,
    }
}

/// Stands in for the identity of CC's `logs` array, which the Fuse index
/// memo depends on (`:291-307`): the parent hands this component a fresh
/// `Vec` every render, so what is compared is every field the searchable
/// text, the order, the rows and `onSelect` read from a result.
fn deep_search_logs_signature(logs: &[LogOption]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    logs.len().hash(&mut hasher);
    for log in logs {
        log.full_path.hash(&mut hasher);
        log.modified.hash(&mut hasher);
        log.session_id.hash(&mut hasher);
        log.leaf_uuid.hash(&mut hasher);
        log.custom_title.hash(&mut hasher);
        log.summary.hash(&mut hasher);
        log.first_prompt.hash(&mut hasher);
        log.agent_name.hash(&mut hasher);
        log.git_branch.hash(&mut hasher);
        log.tag.hash(&mut hasher);
        log.pr_number.hash(&mut hasher);
        log.pr_repository.hash(&mut hasher);
        log.project_path.hash(&mut hasher);
        log.file_size.hash(&mut hasher);
        log.message_count.hash(&mut hasher);
        log.is_lite.hash(&mut hasher);
        log.messages.len().hash(&mut hasher);
        first_message_uuid(log).hash(&mut hasher);
    }
    hasher.finish()
}

/// CC's `log.messages[0]?.uuid`; `None` is `undefined`.
fn first_message_uuid(log: &LogOption) -> Option<String> {
    log.messages
        .first()
        .and_then(|message| message.get("uuid"))
        .and_then(|uuid| uuid.as_str())
        .map(str::to_string)
}

/// Maps to: CC `LogSelector.tsx:385-406` (`titleFilteredLogs`) and
/// `:471-507` (the merge). The instant title filter runs over the filtered
/// logs; then the results — already checked to answer the current debounced
/// query — not among the title matches are appended in their order, with no
/// tag, branch or worktree filter. CC tells the two apart by
/// `log.messages[0]?.uuid`: the lite logs `/resume` lists have no messages,
/// so every one reads `undefined` there and the results are appended only
/// when no log matched by title.
fn merge_title_and_deep_search_logs(
    logs: &[LogOption],
    query_lower: &str,
    deep_search: Option<&DeepSearchResults>,
) -> Vec<LogOption> {
    // CC `if (!searchQuery)` (`:388`): a query of spaces still filters.
    let mut filtered = if query_lower.is_empty() {
        logs.to_vec()
    } else {
        logs.iter()
            .filter(|log| log_matches_query(log, query_lower))
            .cloned()
            .collect::<Vec<_>>()
    };
    let Some(deep_search) = deep_search else {
        return filtered;
    };

    let title_match_ids = filtered
        .iter()
        .map(first_message_uuid)
        .collect::<HashSet<_>>();
    let transcript_only_matches = deep_search
        .results
        .iter()
        .map(|result| &result.log)
        .filter(|log| !title_match_ids.contains(&first_message_uuid(log)))
        .cloned()
        .collect::<Vec<_>>();
    filtered.extend(transcript_only_matches);
    filtered
}

/// CC's merge condition (`:478-481`): the results show only while they
/// answer the current debounced query.
fn answering_deep_search<'a>(
    deep_search: Option<&'a DeepSearchResults>,
    debounced_query: &str,
) -> Option<&'a DeepSearchResults> {
    deep_search
        .filter(|deep_search| !debounced_query.is_empty() && deep_search.query == debounced_query)
}

fn unique_tags(logs: &[LogOption]) -> Vec<String> {
    let mut tags = logs
        .iter()
        .filter_map(|log| log.tag.as_deref())
        .filter(|tag| !tag.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    tags.sort();
    tags.dedup();
    tags
}

fn tag_tabs_for_logs(logs: &[LogOption]) -> Vec<String> {
    let tags = unique_tags(logs);
    if tags.is_empty() {
        Vec::new()
    } else {
        std::iter::once(ALL_TAG_LABEL.to_string())
            .chain(tags)
            .collect()
    }
}

fn selected_tag<'a>(tag_tabs: &'a [String], selected_tag_index: usize) -> Option<&'a str> {
    tag_tabs
        .get(selected_tag_index)
        .and_then(|tag| (tag != ALL_TAG_LABEL).then_some(tag.as_str()))
}

fn log_matches_structured_filters(
    log: &LogOption,
    selected_tag: Option<&str>,
    branch_filter_enabled: bool,
    current_branch: Option<&str>,
    has_multiple_worktrees: bool,
    show_all_worktrees: bool,
    current_project_path: &str,
) -> bool {
    if let Some(tag) = selected_tag {
        if log.tag.as_deref() != Some(tag) {
            return false;
        }
    }

    if branch_filter_enabled {
        if let Some(branch) = current_branch {
            if log.git_branch.as_deref() != Some(branch) {
                return false;
            }
        }
    }

    if has_multiple_worktrees && !show_all_worktrees {
        if log.project_path.as_deref() != Some(current_project_path) {
            return false;
        }
    }

    true
}

fn clamp_focus(focused: usize, count: usize) -> usize {
    focused.min(count.saturating_sub(1))
}

fn clamp_visible_from(visible_from: usize, visible_count: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        visible_from.min(count.saturating_sub(visible_count.max(1)))
    }
}

fn visible_from_for_focus(
    focused: usize,
    visible_from: usize,
    visible_count: usize,
    count: usize,
) -> usize {
    if count == 0 {
        return 0;
    }
    let visible_count = visible_count.max(1);
    let mut next = clamp_visible_from(visible_from, visible_count, count);
    if focused < next {
        next = focused;
    } else if focused >= next + visible_count {
        next = focused.saturating_sub(visible_count).saturating_add(1);
    }
    clamp_visible_from(next, visible_count, count)
}

fn is_plain_printable_search_char(c: char, modifiers: KeyModifiers) -> bool {
    !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) && !c.is_control()
}

fn is_empty_search_trigger(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('/'))
        && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn is_search_exit_shortcut(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('n')) && modifiers.contains(KeyModifiers::CONTROL)
}

fn is_empty_search_backspace_exit_key(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    (matches!(code, KeyCode::Backspace) && !modifiers.contains(KeyModifiers::ALT))
        || (matches!(code, KeyCode::Char('h') | KeyCode::Char('H'))
            && modifiers.contains(KeyModifiers::CONTROL))
}

fn is_empty_search_ctrl_d_exit_key(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('d') | KeyCode::Char('D'))
        && modifiers.contains(KeyModifiers::CONTROL)
}

fn is_search_ctrl_c_swallow_key(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('c') | KeyCode::Char('C'))
        && modifiers.contains(KeyModifiers::CONTROL)
}

fn should_show_agentic_search_option(query: &str, notice_active: bool) -> bool {
    !query.js_trim().is_empty() && is_agentic_search_enabled() && !notice_active
}

/// CC `:194` `isDeepSearchEnabled = "external" === 'ant'`: the Fuse search
/// over each log's searchable text (see `build_searchable_text`) exists only
/// for the internal audience.
fn is_deep_search_enabled() -> bool {
    crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    )
}

/// CC `:201` `isAgenticSearchEnabled = "external" === 'ant'`: the
/// "Search deeply using Claude" row exists only for the internal audience.
fn is_agentic_search_enabled() -> bool {
    crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    )
}

fn is_agentic_search_focus_key(code: &KeyCode) -> bool {
    matches!(code, KeyCode::Enter | KeyCode::Down)
}

/// The four footers' `ConfigurableShortcutHint action="confirm:no"
/// context="Confirmation" fallback="Esc"` (`LogSelector.tsx:1247-1324`) is
/// `cancel`, the component's `use_shortcut_display` of it.
fn search_footer_text(cancel: &str, is_searching: bool) -> String {
    // Official LogSelector keeps the footer action as `Enter to select` even
    // when Enter/Down first moves focus to the optional agentic-search row.
    // `isSearching && isDeepSearchEnabled ? 'Searching…' : 'Type to Search'`
    // (`:1284-1286`); `is_searching` is only ever set with deep search on.
    let lead = if is_searching {
        "Searching…"
    } else {
        "Type to Search"
    };
    format!("{lead} · Enter to select · {cancel} to clear")
}

fn exit_double_press_key(code: &KeyCode, modifiers: &KeyModifiers) -> Option<&'static str> {
    if !modifiers.contains(KeyModifiers::CONTROL) {
        return None;
    }
    match code {
        KeyCode::Char('c') | KeyCode::Char('C') => Some("Ctrl-C"),
        KeyCode::Char('d') | KeyCode::Char('D') => Some("Ctrl-D"),
        _ => None,
    }
}

fn exit_pending_footer_text(key_name: &str) -> String {
    format!("Press {key_name} again to exit")
}

fn active_exit_pending_footer(
    last_key_name: Option<&'static str>,
    ctrl_c_pending: bool,
    ctrl_d_pending: bool,
) -> Option<String> {
    match last_key_name {
        Some("Ctrl-C") if ctrl_c_pending => Some(exit_pending_footer_text("Ctrl-C")),
        Some("Ctrl-D") if ctrl_d_pending => Some(exit_pending_footer_text("Ctrl-D")),
        _ if ctrl_c_pending => Some(exit_pending_footer_text("Ctrl-C")),
        _ if ctrl_d_pending => Some(exit_pending_footer_text("Ctrl-D")),
        _ => None,
    }
}

fn rename_footer_text(cancel: &str) -> String {
    format!("Enter to save · {cancel} to cancel")
}

fn agentic_search_option_footer_text(cancel: &str) -> String {
    format!("Enter to search · ↓ to skip · {cancel} to cancel")
}

fn log_selector_title_label() -> &'static str {
    "Resume Session"
}

fn focused_displayed_log_number(
    focused_row: Option<&LogDisplayRow>,
    displayed_logs: &[LogOption],
) -> usize {
    let Some(row) = focused_row else {
        return 0;
    };
    // CC `LogSelector.tsx:815-817`.
    let focused_session_id = get_session_id_from_log(&row.log);
    displayed_logs
        .iter()
        .position(|log| get_session_id_from_log(log) == focused_session_id)
        .map(|index| index + 1)
        .unwrap_or(0)
}

fn log_selector_title_count(
    view_mode: ViewMode,
    focused_row: Option<&LogDisplayRow>,
    displayed_logs: &[LogOption],
    visible_count: usize,
) -> String {
    if view_mode != ViewMode::List || displayed_logs.len() <= visible_count {
        return String::new();
    }
    let focused_number = focused_displayed_log_number(focused_row, displayed_logs).max(1);
    format!(" ({focused_number} of {})", displayed_logs.len())
}

#[allow(clippy::too_many_arguments)]
fn list_footer_text(
    can_toggle_all_projects: bool,
    show_all_projects: bool,
    current_branch: bool,
    has_multiple_worktrees: bool,
    show_all_worktrees: bool,
    _has_tag_tabs: bool,
    expand_hint: Option<&str>,
    cancel: &str,
) -> String {
    let mut parts = Vec::new();
    // CC `:1300-1305`: only with an `onToggleAllProjects` to call.
    if can_toggle_all_projects {
        parts.push(if show_all_projects {
            "Ctrl+A to show current dir".to_string()
        } else {
            "Ctrl+A to show all projects".to_string()
        });
    }
    if current_branch {
        parts.push("Ctrl+B to toggle branch".to_string());
    }
    if has_multiple_worktrees {
        parts.push(if show_all_worktrees {
            "Ctrl+W to show current worktree".to_string()
        } else {
            "Ctrl+W to show all worktrees".to_string()
        });
    }
    parts.push("Ctrl+V to preview".to_string());
    parts.push("Ctrl+R to rename".to_string());
    parts.push("Type to search".to_string());
    parts.push(format!("{cancel} to cancel"));
    if let Some(hint) = expand_hint.filter(|hint| !hint.is_empty()) {
        parts.push(hint.to_string());
    }
    parts.join(" · ")
}

#[component]
pub fn LogSelector<'a>(
    props: &mut LogSelectorProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut focused_index = hooks.use_state(|| 0usize);
    let mut visible_from_index = hooks.use_state(|| 0usize);
    let mut view_mode = hooks.use_state(|| ViewMode::List);
    // Maps to: CC LogSelector.tsx:192 `useTerminalFocus()` → SearchBox.
    let is_terminal_focused = hooks.use_terminal_focus();
    let search = use_search_input(
        &mut hooks,
        props.initial_search_query.as_deref().unwrap_or_default(),
    );
    let rename_input = use_search_input(&mut hooks, "");
    // CC `:255-275`: the debounced deep-search query, its pending 300 ms
    // timeout, the results with the query they answer, and `isSearching`.
    // The three effects that drive them (`:259-268`, `:408-417`, `:419-469`)
    // run in the body below, each when its dependencies change — the refs
    // hold the dependencies they last ran with. The pending timeout is a ref
    // as well: setting it must not cost a render of its own, as
    // `setTimeout` does not. The results sit behind an `Arc` so a render
    // reads them without copying.
    let mut debounced_deep_search_query = hooks.use_state(String::new);
    let mut deep_search_deadline = hooks.use_ref(|| Option::<(String, std::time::Instant)>::None);
    let mut deep_search_results =
        hooks.use_state(|| Option::<std::sync::Arc<DeepSearchResults>>::None);
    let mut is_searching = hooks.use_state(|| false);
    let mut debounce_effect_deps = hooks.use_ref(|| Option::<String>::None);
    let mut searching_effect_deps = hooks.use_ref(|| Option::<(String, String)>::None);
    let mut search_effect_deps = hooks.use_ref(|| Option::<(String, u64)>::None);
    let mut pending_cancel = hooks.use_state(|| false);
    let exit_ctrl_c = use_double_press(&mut hooks);
    let exit_ctrl_d = use_double_press(&mut hooks);
    let mut exit_pending_key = hooks.use_state(|| Option::<&'static str>::None);
    let mut pending_select = hooks.use_state(|| Option::<usize>::None);
    let mut pending_selection = hooks.use_state(|| Option::<LogOption>::None);
    let mut preview_log = hooks.use_state(|| Option::<LogOption>::None);
    let mut pending_toggle_all_projects = hooks.use_state(|| false);
    let mut selected_tag_index = hooks.use_state(|| 0usize);
    let mut branch_filter_enabled = hooks.use_state(|| false);
    let mut show_all_worktrees = hooks.use_state(|| false);
    let mut expanded_group_session_ids = hooks.use_state(Vec::<String>::new);
    let mut pending_rename_save =
        hooks.use_state(|| Option::<(String, String, Option<std::path::PathBuf>)>::None);
    let mut is_agentic_search_option_focused = hooks.use_state(|| false);
    let mut agentic_search_notice = hooks.use_state(|| Option::<String>::None);
    let mut load_more_signature = hooks.use_state(|| Option::<(usize, usize, usize)>::None);
    let current_project_path = hooks.use_const(|| {
        crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string()
    });
    // Maps to: CC LogSelector.tsx:203,206,277-282 — `currentBranch` starts
    // null and `hasMultipleWorktrees` false; a mount effect fills them from two
    // independent `getBranch().then(...)` / `getWorktreePaths(currentCwd)
    // .then(...)` promises. Both Rust projections spawn git synchronously, so
    // each runs on its own worker thread and lands through `use_future` on the
    // render thread (Contract C: no cross-thread `State::set`). A sync call
    // inside the async block would still block rendering, since `use_future`
    // is polled in the render loop. Calling them from the render body froze
    // the picker for the whole git round-trip on mount.
    let mut current_branch_state = hooks.use_state(|| Option::<String>::None);
    let mut has_multiple_worktrees_state = hooks.use_state(|| false);
    let branch_receiver = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("log-selector-branch".to_string())
            .spawn(move || {
                let branch = crate::utils::git::get_branch();
                let _ = sender.send_blocking((!branch.is_empty()).then_some(branch));
            });
        std::sync::Arc::new(receiver)
    });
    hooks.use_future(async move {
        if let Ok(branch) = branch_receiver.recv().await {
            current_branch_state.set(branch);
        }
    });
    let worktrees_receiver = hooks.use_const({
        let current_project_path = current_project_path.clone();
        move || {
            let (sender, receiver) = async_channel::bounded(1);
            let _ = std::thread::Builder::new()
                .name("log-selector-worktrees".to_string())
                .spawn(move || {
                    let paths =
                        crate::utils::get_worktree_paths::get_worktree_paths(&current_project_path);
                    let _ = sender.send_blocking(paths.len() > 1);
                });
            std::sync::Arc::new(receiver)
        }
    });
    hooks.use_future(async move {
        if let Ok(multiple) = worktrees_receiver.recv().await {
            has_multiple_worktrees_state.set(multiple);
        }
    });
    let current_branch = current_branch_state.read().clone();
    let has_multiple_worktrees = has_multiple_worktrees_state.get();

    let (terminal_width, terminal_rows) = hooks.use_terminal_size();
    let theme = hooks.use_context::<Theme>();
    // The footers' `ConfigurableShortcutHint` (`:1247-1324`), built as one
    // string, so the hook runs here.
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Confirmation,
        "Esc",
    );
    // No hooks may move below the preview/list conditional return.
    let columns = props.force_width.unwrap_or(terminal_width as usize);
    let max_height = if props.max_height == 0 {
        terminal_rows.saturating_sub(2).max(1) as usize
    } else {
        props.max_height
    };
    let tag_tabs = tag_tabs_for_logs(&props.logs);
    if selected_tag_index.get() >= tag_tabs.len().max(1) {
        selected_tag_index.set(0);
    }
    let selected_tag = selected_tag(&tag_tabs, selected_tag_index.get());
    let filter_indicators = {
        let mut indicators = Vec::new();
        if branch_filter_enabled.get() {
            if let Some(branch) = current_branch.as_deref() {
                indicators.push(branch.to_string());
            }
        }
        if has_multiple_worktrees && !show_all_worktrees.get() {
            indicators.push("current worktree".to_string());
        }
        indicators
    };

    // Maps to CC LogSelector.tsx:
    // searchBoxLines=3, headerLines=5+searchBoxLines(+filters+tagTabs), footerLines=2.
    let search_box_lines = 3usize;
    let tag_tabs_lines = usize::from(!tag_tabs.is_empty());
    let show_additional_filter_line =
        !filter_indicators.is_empty() && view_mode.get() != ViewMode::Search;
    let header_lines =
        5usize + search_box_lines + tag_tabs_lines + usize::from(show_additional_filter_line);
    let footer_lines = 2usize;
    let visible_count = ((max_height).saturating_sub(header_lines + footer_lines) / 3).max(1);

    let query = search.text();
    let query_lower = query.to_lowercase();
    let structurally_filtered_logs: Vec<LogOption> = props
        .logs
        .clone()
        .into_iter()
        .filter(|log| {
            log_matches_structured_filters(
                log,
                selected_tag,
                branch_filter_enabled.get(),
                current_branch.as_deref(),
                has_multiple_worktrees,
                show_all_worktrees.get(),
                &current_project_path,
            )
        })
        .collect();
    let deep_search_enabled = is_deep_search_enabled();
    // CC `:259-268`, deps `[deferredSearchQuery]` (the deferred value is the
    // query by the time effects run): an empty query clears the debounced one
    // at once, any other restarts the 300 ms timeout.
    let debounce_due = debounce_effect_deps.read().as_deref() != Some(query.as_str());
    if debounce_due {
        debounce_effect_deps.set(Some(query.clone()));
        if query.is_empty() {
            let pending = deep_search_deadline.read().is_some();
            if pending {
                deep_search_deadline.set(None);
            }
            let changed = !debounced_deep_search_query.read().is_empty();
            if changed {
                debounced_deep_search_query.set(String::new());
            }
        } else {
            deep_search_deadline.set(Some((
                query.clone(),
                std::time::Instant::now() + DEEP_SEARCH_DEBOUNCE,
            )));
        }
    }
    // `setTimeout(setDebouncedDeepSearchQuery, 300, deferredSearchQuery)`
    // (`:262-266`) as a deadline poll (PORTING `Resettable one-shot JS timer →
    // deadline poll`): it fires within [300, 375) ms of the last keystroke,
    // and polls only while a deadline is pending — read after the block above,
    // so the keystroke that sets one starts the poll in the same pass.
    let deep_search_pending = deep_search_deadline.read().is_some();
    hooks.use_interval(
        move || {
            let due = deep_search_deadline
                .read()
                .as_ref()
                .filter(|(_, deadline)| std::time::Instant::now() >= *deadline)
                .map(|(query, _)| query.clone());
            if let Some(query) = due {
                deep_search_deadline.set(None);
                let changed = *debounced_deep_search_query.read() != query;
                if changed {
                    debounced_deep_search_query.set(query);
                }
            }
        },
        deep_search_pending.then_some(DEEP_SEARCH_DEBOUNCE / 4),
    );
    let debounced_query = debounced_deep_search_query.read().clone();
    // CC `:408-417`, deps `[deferredSearchQuery, debouncedDeepSearchQuery]`:
    // a query still waiting on the debounce shows "Searching…". Only the
    // search effect below turns it off.
    let searching_deps = (query.clone(), debounced_query.clone());
    let searching_due = searching_effect_deps.read().as_ref() != Some(&searching_deps);
    if searching_due {
        searching_effect_deps.set(Some(searching_deps));
        if deep_search_enabled
            && !query.is_empty()
            && query != debounced_query
            && !is_searching.get()
        {
            is_searching.set(true);
        }
    }
    // CC `:419-469`, deps `[debouncedDeepSearchQuery, fuseIndex]` — the index
    // is rebuilt whenever `logs` changes. CC runs the search in a
    // `setTimeout(0)` after the commit; here it runs in this pass, once per
    // debounced query and set of logs, over every log. With deep search off
    // the effect only ever clears, so the logs need no signature.
    let logs_signature = if deep_search_enabled {
        deep_search_logs_signature(&props.logs)
    } else {
        0
    };
    let search_deps = (debounced_query.clone(), logs_signature);
    let search_due = search_effect_deps.read().as_ref() != Some(&search_deps);
    if search_due {
        search_effect_deps.set(Some(search_deps));
        if !deep_search_enabled || debounced_query.is_empty() {
            if deep_search_results.read().is_some() {
                deep_search_results.set(None);
            }
        } else {
            deep_search_results.set(Some(std::sync::Arc::new(deep_search(
                &props.logs,
                &debounced_query,
            ))));
        }
        if is_searching.get() {
            is_searching.set(false);
        }
    }
    let current_deep_search_results = deep_search_results.read().clone();
    let answering_results =
        answering_deep_search(current_deep_search_results.as_deref(), &debounced_query);
    let displayed_logs = merge_title_and_deep_search_logs(
        &structurally_filtered_logs,
        &query_lower,
        answering_results,
    );
    let max_label_width = columns.saturating_sub(4).max(30);
    // CC `:1185-1191` `isNodeExpanded`: every group opens in search mode or
    // under the branch filter — not merely while a query filters the list.
    let expand_all_groups = view_mode.get() == ViewMode::Search || branch_filter_enabled.get();
    let expanded_groups = expanded_group_session_ids.read().clone();
    let displayed_rows = group_log_rows(
        &displayed_logs,
        max_label_width,
        props.show_all_projects,
        &expanded_groups,
        expand_all_groups,
        answering_results.map(|deep_search| &deep_search.snippets),
        theme.warning,
    );
    let displayed_len = displayed_rows.len();
    let focused = clamp_focus(focused_index.get(), displayed_len);
    if focused != focused_index.get() {
        focused_index.set(focused);
    }
    let visible_from = visible_from_for_focus(
        focused,
        visible_from_index.get(),
        visible_count,
        displayed_len,
    );
    if visible_from != visible_from_index.get() {
        visible_from_index.set(visible_from);
    }

    let has_load_more = !props.on_load_more.is_default();
    let load_more_count = visible_count.saturating_mul(3);
    // CC's `focusedIndex` (`:215`, `:806`, `:815-819`): the focused log's
    // 1-based place in `displayedLogs`, found by session id — not the row.
    let focused_log_number =
        focused_displayed_log_number(displayed_rows.get(focused), &displayed_logs).max(1);
    let should_load_more = has_load_more
        && focused_log_number.saturating_add(visible_count.saturating_mul(2))
            >= displayed_logs.len();
    // CC's effect deps (`:1013-1019`); `onLoadMore` is stable there
    // (`ResumeConversation.tsx:164-183`, no deps), and a reload remounts the
    // selector (`ResumeConversation` keys it by its load generation).
    let current_load_more_signature = (focused_log_number, visible_count, displayed_logs.len());

    hooks.use_propagated_terminal_events({
        let displayed_len = displayed_len;
        let display_rows = displayed_rows.clone();
        let visible_count = visible_count;
        let tag_tabs_len = tag_tabs.len();
        let can_toggle_all_projects = !props.on_toggle_all_projects.is_default();
        let has_multiple_worktrees = has_multiple_worktrees;
        move |event| match event.event() {
            // CC LogSelector.tsx:231-250 → useSearchInput InputEvent bridge.
            TerminalEvent::Paste(text) if view_mode.get() == ViewMode::Search => {
                let mut search = search;
                search.reset_key_state(&KeyCode::Char(' '), &KeyModifiers::empty());
                search.insert_text(text);
                agentic_search_notice.set(None);
                is_agentic_search_option_focused.set(false);
                focused_index.set(0);
                visible_from_index.set(0);
                event.stop_propagation();
            }
            TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) if *kind != KeyEventKind::Release => {
                if view_mode.get() == ViewMode::Preview {
                    return;
                }

                if view_mode.get() == ViewMode::Rename {
                    let mut rename_input = rename_input;
                    match code {
                        KeyCode::Esc => {
                            rename_input.clear();
                            view_mode.set(ViewMode::List);
                            event.stop_propagation();
                            return;
                        }
                        KeyCode::Enter => {
                            // CC `handleRenameSubmit` (`:668-685`): a title
                            // to save leaves the box only once the save has
                            // gone through (the render below); anything else
                            // leaves it now.
                            let idx = clamp_focus(focused_index.get(), displayed_len);
                            let title = rename_input.text().js_trim().to_string();
                            match display_rows.get(idx) {
                                Some(row) if !title.is_empty() => {
                                    pending_rename_save.set(Some((
                                        row.group_session_id.clone(),
                                        title,
                                        row.log.full_path.clone(),
                                    )));
                                }
                                _ => {
                                    rename_input.clear();
                                    view_mode.set(ViewMode::List);
                                }
                            }
                            event.stop_propagation();
                            return;
                        }
                        _ => {
                            if rename_input.handle_edit_key(code, modifiers) {
                                event.stop_propagation();
                            }
                            return;
                        }
                    }
                }

                if view_mode.get() == ViewMode::Search {
                    let mut search = search;
                    // Source passthroughCtrlKeys=['n'] precedes ring reset.
                    if !is_search_exit_shortcut(code, modifiers) {
                        search.reset_key_state(code, modifiers);
                    }
                    match code {
                        KeyCode::Esc => {
                            if !search.is_empty() {
                                search.clear();
                                agentic_search_notice.set(None);
                                is_agentic_search_option_focused.set(false);
                                focused_index.set(0);
                                visible_from_index.set(0);
                            } else {
                                view_mode.set(ViewMode::List);
                            }
                            event.stop_propagation();
                            return;
                        }
                        _ if is_search_exit_shortcut(code, modifiers) => {
                            view_mode.set(ViewMode::List);
                            is_agentic_search_option_focused.set(false);
                            event.stop_propagation();
                            return;
                        }
                        _ if search.is_empty()
                            && is_empty_search_backspace_exit_key(code, modifiers) =>
                        {
                            view_mode.set(ViewMode::List);
                            is_agentic_search_option_focused.set(false);
                            event.stop_propagation();
                            return;
                        }
                        _ if search.is_empty()
                            && is_empty_search_ctrl_d_exit_key(code, modifiers) =>
                        {
                            view_mode.set(ViewMode::List);
                            is_agentic_search_option_focused.set(false);
                            event.stop_propagation();
                            return;
                        }
                        _ if is_search_ctrl_c_swallow_key(code, modifiers) => {
                            event.stop_propagation();
                            return;
                        }
                        _ if is_agentic_search_focus_key(code) => {
                            if should_show_agentic_search_option(
                                &search.text(),
                                agentic_search_notice.read().is_some(),
                            ) {
                                view_mode.set(ViewMode::List);
                                is_agentic_search_option_focused.set(true);
                            } else {
                                view_mode.set(ViewMode::List);
                                focused_index.set(clamp_focus(focused_index.get(), displayed_len));
                                visible_from_index.set(visible_from_for_focus(
                                    focused_index.get(),
                                    visible_from_index.get(),
                                    visible_count,
                                    displayed_len,
                                ));
                            }
                            event.stop_propagation();
                            return;
                        }
                        KeyCode::Up => {
                            view_mode.set(ViewMode::List);
                            event.stop_propagation();
                            return;
                        }
                        _ => {
                            let before = search.text();
                            if search.handle_edit_key(code, modifiers) {
                                if search.text() != before {
                                    agentic_search_notice.set(None);
                                    is_agentic_search_option_focused.set(false);
                                    focused_index.set(0);
                                    visible_from_index.set(0);
                                }
                                event.stop_propagation();
                            }
                            return;
                        }
                    }
                }

                if let Some(key_name) = exit_double_press_key(code, modifiers) {
                    exit_pending_key.set(Some(key_name));
                    match key_name {
                        "Ctrl-C" => {
                            exit_ctrl_c.press();
                            if exit_ctrl_c.take_triggered() {
                                exit_pending_key.set(None);
                                pending_cancel.set(true);
                            }
                        }
                        "Ctrl-D" => {
                            exit_ctrl_d.press();
                            if exit_ctrl_d.take_triggered() {
                                exit_pending_key.set(None);
                                pending_cancel.set(true);
                            }
                        }
                        _ => {}
                    }
                    event.stop_propagation();
                    return;
                }

                if is_agentic_search_option_focused.get() {
                    match code {
                        KeyCode::Enter => {
                            agentic_search_notice
                                .set(Some(AGENTIC_SEARCH_READONLY_NOTICE.to_string()));
                            is_agentic_search_option_focused.set(false);
                            event.stop_propagation();
                            return;
                        }
                        KeyCode::Down => {
                            is_agentic_search_option_focused.set(false);
                            event.stop_propagation();
                            return;
                        }
                        KeyCode::Up => {
                            is_agentic_search_option_focused.set(false);
                            view_mode.set(ViewMode::Search);
                            event.stop_propagation();
                            return;
                        }
                        KeyCode::Esc => {
                            pending_cancel.set(true);
                            event.stop_propagation();
                            return;
                        }
                        _ => {}
                    }
                }

                match code {
                    KeyCode::Esc => {
                        pending_cancel.set(true);
                        event.stop_propagation();
                    }
                    KeyCode::Enter => {
                        let idx = clamp_focus(focused_index.get(), displayed_len);
                        if idx < displayed_len {
                            pending_select.set(Some(idx));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if displayed_len == 0 || focused_index.get() == 0 {
                            view_mode.set(ViewMode::Search);
                        } else {
                            let next = focused_index.get().saturating_sub(1);
                            focused_index.set(next);
                            visible_from_index.set(visible_from_for_focus(
                                next,
                                visible_from_index.get(),
                                visible_count,
                                displayed_len,
                            ));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if displayed_len > 0 {
                            let next = if focused_index.get() + 1 < displayed_len {
                                focused_index.get() + 1
                            } else {
                                0
                            };
                            focused_index.set(next);
                            visible_from_index.set(visible_from_for_focus(
                                next,
                                visible_from_index.get(),
                                visible_count,
                                displayed_len,
                            ));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::PageDown => {
                        if displayed_len > 0 {
                            let next = (focused_index.get() + visible_count)
                                .min(displayed_len.saturating_sub(1));
                            focused_index.set(next);
                            visible_from_index.set(visible_from_for_focus(
                                next,
                                visible_from_index.get(),
                                visible_count,
                                displayed_len,
                            ));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::PageUp => {
                        if displayed_len > 0 {
                            let next = focused_index.get().saturating_sub(visible_count);
                            focused_index.set(next);
                            visible_from_index.set(visible_from_for_focus(
                                next,
                                visible_from_index.get(),
                                visible_count,
                                displayed_len,
                            ));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::Home => {
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    KeyCode::End => {
                        if displayed_len > 0 {
                            let next = displayed_len - 1;
                            focused_index.set(next);
                            visible_from_index.set(visible_from_for_focus(
                                next,
                                visible_from_index.get(),
                                visible_count,
                                displayed_len,
                            ));
                        }
                        event.stop_propagation();
                    }
                    KeyCode::Right => {
                        let idx = clamp_focus(focused_index.get(), displayed_len);
                        if let Some(row) = display_rows.get(idx) {
                            if row.is_group_parent && row.has_children {
                                let mut expanded = expanded_group_session_ids.read().clone();
                                if !is_group_expanded(&row.group_session_id, &expanded) {
                                    expanded.push(row.group_session_id.clone());
                                    expanded_group_session_ids.set(expanded);
                                }
                                event.stop_propagation();
                            }
                        }
                    }
                    KeyCode::Left => {
                        let idx = clamp_focus(focused_index.get(), displayed_len);
                        if let Some(row) = display_rows.get(idx) {
                            if row.has_children {
                                let mut expanded = expanded_group_session_ids.read().clone();
                                expanded.retain(|id| id != &row.group_session_id);
                                expanded_group_session_ids.set(expanded);
                                if row.is_child {
                                    if let Some(parent_idx) =
                                        display_rows.iter().position(|candidate| {
                                            candidate.is_group_parent
                                                && candidate.group_session_id
                                                    == row.group_session_id
                                        })
                                    {
                                        focused_index.set(parent_idx);
                                        visible_from_index.set(visible_from_for_focus(
                                            parent_idx,
                                            visible_from_index.get(),
                                            visible_count,
                                            displayed_len,
                                        ));
                                    }
                                }
                                event.stop_propagation();
                            }
                        }
                    }
                    KeyCode::Tab if tag_tabs_len > 0 => {
                        selected_tag_index.set((selected_tag_index.get() + 1) % tag_tabs_len);
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    KeyCode::BackTab if tag_tabs_len > 0 => {
                        selected_tag_index
                            .set((selected_tag_index.get() + tag_tabs_len - 1) % tag_tabs_len);
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    // CC `:945`: only with an `onToggleAllProjects` to call.
                    KeyCode::Char('a')
                        if modifiers.contains(KeyModifiers::CONTROL) && can_toggle_all_projects =>
                    {
                        pending_toggle_all_projects.set(true);
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    // CC `:948-953`: toggles whether or not a branch is known
                    // (the filter itself needs one, `:365`); the toggle alone
                    // opens every group (`:1185-1191`).
                    KeyCode::Char('b') if modifiers.contains(KeyModifiers::CONTROL) => {
                        branch_filter_enabled.set(!branch_filter_enabled.get());
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    KeyCode::Char('w')
                        if modifiers.contains(KeyModifiers::CONTROL) && has_multiple_worktrees =>
                    {
                        show_all_worktrees.set(!show_all_worktrees.get());
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    KeyCode::Char('r') if modifiers.contains(KeyModifiers::CONTROL) => {
                        if displayed_len > 0 {
                            let mut rename_input = rename_input;
                            rename_input.clear();
                            view_mode.set(ViewMode::Rename);
                        }
                        event.stop_propagation();
                    }
                    KeyCode::Char('v') if modifiers.contains(KeyModifiers::CONTROL) => {
                        let idx = clamp_focus(focused_index.get(), displayed_len);
                        if let Some(row) = display_rows.get(idx) {
                            preview_log.set(Some(row.log.clone()));
                            view_mode.set(ViewMode::Preview);
                        }
                        event.stop_propagation();
                    }
                    _ if is_empty_search_trigger(code, modifiers) => {
                        agentic_search_notice.set(None);
                        is_agentic_search_option_focused.set(false);
                        view_mode.set(ViewMode::Search);
                        event.stop_propagation();
                    }
                    KeyCode::Char(c) if is_plain_printable_search_char(*c, *modifiers) => {
                        let mut search = search;
                        search.set(c.to_string());
                        agentic_search_notice.set(None);
                        is_agentic_search_option_focused.set(false);
                        view_mode.set(ViewMode::Search);
                        focused_index.set(0);
                        visible_from_index.set(0);
                        event.stop_propagation();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });

    if should_load_more && load_more_signature.get() != Some(current_load_more_signature) {
        load_more_signature.set(Some(current_load_more_signature));
        (props.on_load_more)(load_more_count);
    } else if !should_load_more && load_more_signature.get().is_some() {
        load_more_signature.set(None);
    }

    let pending_rename_value = { pending_rename_save.read().clone() };
    if let Some((session_id, title, full_path)) = pending_rename_value {
        pending_rename_save.set(None);
        match crate::utils::session_storage::save_custom_title(
            &session_id,
            &title,
            full_path.as_deref(),
        ) {
            Ok(()) => {
                // CC `:679-681`.
                if crate::utils::session_storage::is_custom_title_enabled() {
                    (props.on_logs_changed)(());
                }
                let mut rename_input = rename_input;
                rename_input.clear();
                view_mode.set(ViewMode::List);
            }
            // CC's `await saveCustomTitle` rejects before `setViewMode`, so
            // the box stays open with what was typed.
            Err(error) => crate::utils::debug::log_for_debugging(&format!(
                "Failed to rename resumed session {session_id}: {error}"
            )),
        }
    }

    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }
    if pending_toggle_all_projects.get() {
        pending_toggle_all_projects.set(false);
        (props.on_toggle_all_projects)(());
    }
    let pending_select_value = pending_select.get();
    if let Some(index) = pending_select_value {
        pending_select.set(None);
        if let Some(row) = displayed_rows.get(index) {
            (props.on_select)(row.log.clone());
        }
    }
    let pending_selection_value = { pending_selection.read().clone() };
    if let Some(log) = pending_selection_value {
        pending_selection.set(None);
        (props.on_select)(log);
    }

    // CC `:1020-1023`: with no logs the selector draws nothing — the frame
    // `/resume` renders between an empty load and its `onDone` included.
    if props.logs.is_empty() {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    if view_mode.get() == ViewMode::Preview {
        let preview = { preview_log.read().clone() };
        if let Some(log) = preview {
            return element! {
                SessionPreview(
                    log: log,
                    max_height: max_height,
                    on_exit: move |_| {
                        preview_log.set(None);
                        view_mode.set(ViewMode::List);
                    },
                    on_select: move |log: LogOption| {
                        pending_selection.set(Some(log));
                    },
                )
            }
            .into_any();
        }
        view_mode.set(ViewMode::List);
    }

    let options: Vec<SelectOptionData> = displayed_rows
        .iter()
        .map(|row| SelectOptionData {
            label: row.label.clone(),
            description: row.description.clone(),
            dim_description: true,
            value: row.value.clone(),
            disabled: false,
            input: None,
        })
        .collect();

    let title_count = log_selector_title_count(
        view_mode.get(),
        displayed_rows.get(focused),
        &displayed_logs,
        visible_count,
    );
    let root_height = max_height.saturating_sub(1).max(1) as u32;
    let is_search = view_mode.get() == ViewMode::Search;
    let is_rename = view_mode.get() == ViewMode::Rename;
    let agentic_notice = agentic_search_notice.read().clone();
    let agentic_option_focused = is_agentic_search_option_focused.get();
    // CC `:1124-1130` reads no view mode: a query typed before Ctrl+R keeps
    // the row above the rename box.
    let show_agentic_option = should_show_agentic_search_option(&query, agentic_notice.is_some());
    let rename_value = rename_input.text();
    // CC `:1159-1162` `getLogDisplayTitle(focusedLog, 'Enter new session name')`.
    let rename_placeholder = displayed_rows
        .get(focused)
        .map(|row| get_log_display_title(&row.log, Some("Enter new session name")))
        .unwrap_or_else(|| "Enter new session name".to_string());
    let title_label = log_selector_title_label();
    let footer_text = if let Some(text) = active_exit_pending_footer(
        exit_pending_key.get(),
        exit_ctrl_c.is_pending(),
        exit_ctrl_d.is_pending(),
    ) {
        text
    } else if is_rename {
        rename_footer_text(&cancel_shortcut)
    } else if agentic_option_focused {
        agentic_search_option_footer_text(&cancel_shortcut)
    } else if is_search {
        search_footer_text(&cancel_shortcut, is_searching.get())
    } else {
        // CC `:646-666` `getExpandCollapseHint`: gated on
        // `isCustomTitleEnabled()` only, so it shows under the branch filter
        // too, from the groups the user expanded.
        let expand_hint = crate::utils::session_storage::is_custom_title_enabled()
            .then(|| expand_collapse_hint(displayed_rows.get(focused), &expanded_groups))
            .flatten();
        list_footer_text(
            !props.on_toggle_all_projects.is_default(),
            props.show_all_projects,
            current_branch.is_some(),
            has_multiple_worktrees,
            show_all_worktrees.get(),
            !tag_tabs.is_empty(),
            expand_hint,
            &cancel_shortcut,
        )
    };

    element! {
        View(flex_direction: FlexDirection::Column, height: root_height, overflow: Overflow::Hidden) {
            View(flex_shrink: 0.0f32) {
                Divider(color: theme.suggestion)
            }
            View(flex_shrink: 0.0f32) {
                Text(content: " ", wrap: TextWrap::NoWrap)
            }
            #(if !tag_tabs.is_empty() {
                Some(element! {
                    TagTabs(
                        tabs: tag_tabs.clone(),
                        selected_index: selected_tag_index.get(),
                        available_width: columns,
                        show_all_projects: props.show_all_projects,
                    )
                }.into_any())
            } else {
                Some(element! {
                    // CC `:1057-1066`: one bold `suggestion` `<Text>`; the
                    // nested `dimColor` count takes the inactive foreground
                    // and keeps the bold.
                    View(flex_shrink: 0.0f32) {
                        Text(segments: Some(vec![StyledSegment::new(title_label), {
                            let mut count = StyledSegment::new(title_count);
                            count.styles.color = Some(theme.inactive);
                            count
                        }]), color: theme.suggestion, weight: Weight::Bold)
                    }
                }.into_any())
            })
            SearchBox(
                query: query.clone(),
                is_focused: is_search,
                is_terminal_focused: is_terminal_focused,
                cursor_offset: Some(search.offset()),
            )
            #(if show_additional_filter_line {
                Some(element! {
                    View(padding_left: 2u32, flex_shrink: 0.0f32) {
                        Text(content: filter_indicators.join(" · "), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                })
            } else {
                None
            })
            View(flex_shrink: 0.0f32) {
                Text(content: " ", wrap: TextWrap::NoWrap)
            }

            #(if show_agentic_option {
                // CC `LogSelector.tsx:1136` `figures.pointer`.
                let pointer = if agentic_option_focused { crate::constants::figures::get().pointer } else { " " };
                // CC `:1133-1139` `color={focused ? 'suggestion' : undefined}`:
                // unfocused is the terminal's own foreground.
                let option_color = agentic_option_focused.then_some(theme.suggestion);
                Some(element! {
                    View(flex_shrink: 0.0f32, flex_direction: FlexDirection::Column) {
                        // CC `:1132` `<Box flexDirection="row" gap={1}>`.
                        View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
                            Text(content: pointer, color: option_color, wrap: TextWrap::NoWrap)
                            Text(content: AGENTIC_SEARCH_OPTION_LABEL, color: option_color, weight: if agentic_option_focused { Weight::Bold } else { Weight::Normal }, wrap: TextWrap::NoWrap)
                        }
                        View(height: 1u32) {}
                    }
                }.into_any())
            } else {
                None
            })

            #(if let Some(notice) = agentic_notice.clone() {
                Some(element! {
                    View(padding_left: 1u32, margin_bottom: 1u32, flex_shrink: 0.0f32) {
                        Text(content: notice, color: theme.inactive, italic: true, wrap: TextWrap::NoWrap)
                    }
                }.into_any())
            } else {
                None
            })

            // No empty-list line: CC shows `No matching sessions found.` only
            // once an agentic search has come back empty or failed
            // (`:1103-1121`), and an empty log list draws nothing (above;
            // `ResumeConversation.tsx:405-407` guards it too).
            #(if is_rename {
                let input_line = if rename_value.is_empty() {
                    rename_placeholder.clone()
                } else {
                    rename_value.clone()
                };
                let input_color = if rename_value.is_empty() { theme.inactive } else { theme.text };
                Some(element! {
                    View(padding_left: 2u32, flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                        Text(content: "Rename session:", weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        View(padding_top: 1u32) {
                            Text(content: input_line, color: input_color, wrap: TextWrap::NoWrap)
                        }
                    }
                }.into_any())
            } else {
                Some(element! {
                    Select(
                        options: options,
                        focused_index: focused,
                        visible_from_index: visible_from,
                        visible_option_count: visible_count,
                        layout: SelectLayout::Expanded,
                        is_disabled: is_search || agentic_option_focused,
                    )
                }.into_any())
            })

            // CC `:1240-1333` `<Box paddingLeft={2}><Text dimColor>`: the
            // default wrap, so at 80 columns the hints fold onto a second row
            // instead of losing "Ctrl+R to rename · … to cancel".
            View(padding_left: 2u32, flex_shrink: 0.0f32) {
                Text(
                    content: footer_text,
                    color: theme.inactive,
                    wrap: TextWrap::Wrap,
                )
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use futures::StreamExt;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::time::{Duration, SystemTime};

    fn summary(id: &str, tag: Option<&str>, branch: Option<&str>, project_path: &str) -> LogOption {
        LogOption {
            session_id: Some(id.to_string()),
            first_prompt: format!("prompt {id}"),
            tag: tag.map(str::to_string),
            git_branch: branch.map(str::to_string),
            project_path: Some(project_path.to_string()),
            full_path: Some(PathBuf::from(format!("/{id}.jsonl"))),
            file_size: Some(1),
            is_lite: Some(false),
            ..LogOption::default()
        }
    }

    #[test]
    fn progressive_load_more_triggers_once_near_end() {
        let requested = Arc::new(AtomicUsize::new(0));
        let call_count = Arc::new(AtomicUsize::new(0));
        let requested_for_handler = requested.clone();
        let count_for_handler = call_count.clone();
        let logs = (0..5)
            .map(|index| summary(&format!("progressive-{index}"), None, None, "/repo"))
            .collect::<Vec<_>>();
        let current_theme = *crate::utils::theme::current();

        let app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                LogSelector(
                    logs: logs,
                    max_height: 20usize,
                    force_width: Some(80usize),
                    on_cancel: move |_| {},
                    on_select: move |_| {},
                    show_all_projects: false,
                    on_load_more: move |count: usize| {
                        count_for_handler.fetch_add(1, AtomicOrdering::SeqCst);
                        requested_for_handler.store(count, AtomicOrdering::SeqCst);
                    },
                    on_toggle_all_projects: move |_| {},
                )
            }
        }
        .into_any();
        // No keys: the run mounts, settles and exits, and the count covers
        // every render up to the exit.
        crate::utils::test_render::play_keys(app, (80, 24), Vec::new());

        assert_eq!(call_count.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(requested.load(AtomicOrdering::SeqCst), 9);
    }

    fn press(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn ctrl_char(ch: char) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(ch));
        event.modifiers = KeyModifiers::CONTROL;
        TerminalEvent::Key(event)
    }

    fn canvas_text(canvas: &Canvas) -> String {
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
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The search mode's footer, whichever lead it shows: with deep search on
    /// (the internal audience) a query waiting on the debounce reads
    /// "Searching…" (`:1284-1286`).
    fn shows_search_footer(text: &str) -> bool {
        text.contains(&search_footer_text("Esc", false))
            || text.contains(&search_footer_text("Esc", true))
    }

    fn session_ids(logs: &[LogOption]) -> Vec<Option<&str>> {
        logs.iter().map(|log| log.session_id.as_deref()).collect()
    }

    /// CC `buildSearchableText` (`:1377-1406`) over `extractSearchableText`
    /// (`:1342-1370`): the metadata, `PR #<n>` before the repository, then
    /// the user and assistant text — string blocks and `text` fields only.
    #[test]
    fn searchable_text_reads_metadata_and_message_text_like_official() {
        let mut log = summary("text", Some("release"), Some("main"), "/repo");
        log.custom_title = Some("Custom".to_string());
        log.pr_number = Some(12);
        log.pr_repository = Some("org/repo".to_string());
        log.messages = vec![
            json!({"type":"user","message":{"content":[
                {"type":"text","text":"needle in user text"},
                {"type":"image"},
                "raw string block"
            ]}}),
            json!({"type":"assistant","message":{"content":"assistant followup"}}),
            json!({"type":"system","message":{"content":"not searched"}}),
            json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hidden"}]}}),
        ];

        assert_eq!(
            build_searchable_text(&log),
            "Custom prompt text main release PR #12 org/repo needle in user text raw string block assistant followup"
        );
    }

    /// The lite logs `/resume` lists carry no messages, so the deep search
    /// reads their metadata. Fuse 7 (Node and Bun) finds both logs below for
    /// `instrmnt`, the literal one first (0.0076 against 0.538); a snippet
    /// needs the query literally (`extractSnippet` is `indexOf` alone); and
    /// since every lite log reads `messages[0]?.uuid` as `undefined`, a
    /// title match keeps the deep results out (`:497-502`).
    #[test]
    fn deep_search_reads_lite_metadata_and_merges_like_official() {
        let mut fuzzy = summary("fuzzy", None, None, "/repo");
        fuzzy.first_prompt = "instrumentation metrics only appear here".to_string();
        let mut literal = summary("literal", None, None, "/repo");
        literal.first_prompt = "instrmnt notes".to_string();
        let both = [fuzzy.clone(), literal.clone()];

        let answered = deep_search(&both, "instrmnt");
        assert_eq!(
            answered
                .results
                .iter()
                .map(|result| result.log.session_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("literal"), Some("fuzzy")]
        );
        let snippet_of = |log: &LogOption| answered.snippets.get(&log_snippet_key(log).unwrap());
        assert!(snippet_of(&literal).is_some());
        assert_eq!(snippet_of(&fuzzy), None);

        let merged = merge_title_and_deep_search_logs(&both, "instrmnt", Some(&answered));
        assert_eq!(session_ids(&merged), [Some("literal")]);

        // No title match: the deep results are appended in their order.
        let only_fuzzy = deep_search(std::slice::from_ref(&fuzzy), "instrmnt");
        let merged = merge_title_and_deep_search_logs(
            std::slice::from_ref(&fuzzy),
            "instrmnt",
            Some(&only_fuzzy),
        );
        assert_eq!(session_ids(&merged), [Some("fuzzy")]);

        // Results for another debounced query are not merged (`:478-481`).
        assert!(answering_deep_search(Some(&only_fuzzy), "instr").is_none());
        assert!(answering_deep_search(Some(&only_fuzzy), "").is_none());

        // `extractSnippet` (`:90-119`), as it runs under Node and Bun:
        // whitespace runs collapse, the context is trimmed toward the match,
        // `…` marks a cut end, and a query not literally there gets none.
        let snippet = |before: &str, matched: &str, after: &str| Snippet {
            before: before.to_string(),
            matched: matched.to_string(),
            after: after.to_string(),
        };
        assert_eq!(
            extract_snippet("alpha beta\t\tgamma needle delta", "NEEDLE", 8),
            Some(snippet("…gamma ", "needle", " delta"))
        );
        assert_eq!(
            extract_snippet(
                "ordinary title metrics dashboard  and more words follow here",
                "metrics",
                6
            ),
            Some(snippet("…title ", "metrics", " dashb…"))
        );
        assert_eq!(
            extract_snippet("instrumentation metrics only appear here", "instrmnt", 50),
            None
        );
    }

    /// Regression for the release SIGABRT (mirror PR #7): the verbatim
    /// `> DATE_TIE_THRESHOLD_MS` gate admits ordering cycles when scores rise
    /// while timestamps cross the window (x≈y, y≈z within 60s, x̸≈z beyond),
    /// which `slice::sort_by` rejects as not a total order. The sort routes
    /// through `js_sort::sort_by`; this test drives the former-cycle triple
    /// through it. The asserted order is the deterministic merge outcome of
    /// the OFFICIAL comparator: x/y are within the window (score decides,
    /// x first), z is over the window against both (newest first).
    #[test]
    fn deep_search_ranking_survives_a_cycle_across_the_date_tie_window() {
        let result = |id: &str, score: f64, seconds: u64| DeepSearchResult {
            log: LogOption {
                session_id: Some(id.to_string()),
                modified: SystemTime::UNIX_EPOCH + Duration::from_secs(seconds),
                ..LogOption::default()
            },
            score,
        };
        let mut results = vec![
            result("x", 0.0, 0),
            result("y", 0.1, 50),
            result("z", 0.2, 110),
        ];
        sort_deep_search_results(&mut results);
        assert_eq!(
            results
                .iter()
                .map(|entry| entry.log.session_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("z"), Some("x"), Some("y")]
        );
    }

    #[test]
    fn agentic_search_option_is_ui_only_and_query_gated() {
        // Agentic search is not wired in this build; the notice says so.
        assert!(AGENTIC_SEARCH_READONLY_NOTICE.contains("UI-only"));
    }

    #[test]
    fn rename_submit_persists_selected_full_path_and_notifies_parent() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let path = std::env::temp_dir().join(format!(
            "cometix-log-selector-rename-{}.jsonl",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &path,
            format!(
                "{}\n",
                json!({
                    "type":"user",
                    "uuid":"rename-ui-root",
                    "parentUuid":null,
                    "message":{"role":"user","content":"rename me"}
                })
            ),
        )
        .unwrap();
        let mut log = summary("rename-ui", None, Some("main"), "/other/project");
        log.full_path = Some(path.clone());
        log.file_size = Some(std::fs::metadata(&path).unwrap().len());
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_for_handler = callback_count.clone();
        let current_theme = *crate::utils::theme::current();
        let app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                LogSelector(
                    logs: vec![log],
                    max_height: 20usize,
                    force_width: Some(80usize),
                    on_cancel: move |_| {},
                    on_select: move |_| {},
                    on_logs_changed: move |_| {
                        callback_for_handler.fetch_add(1, AtomicOrdering::SeqCst);
                    },
                    show_all_projects: false,
                    on_toggle_all_projects: move |_| {},
                )
            }
        }
        .into_any();
        // The rename saves in the render after Enter (`pending_rename_save`).
        crate::utils::test_render::play_keys(
            app,
            (80, 24),
            crate::utils::test_render::KeyBatch::each(vec![
                ctrl_char('r'),
                press(KeyCode::Char('N')),
                press(KeyCode::Char('e')),
                press(KeyCode::Char('w')),
                press(KeyCode::Enter),
            ]),
        );

        let entries = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let renamed = entries.last().unwrap();
        assert_eq!(renamed["type"], "custom-title");
        assert_eq!(renamed["customTitle"], "New");
        assert_eq!(renamed["sessionId"], "rename-ui");
        assert_eq!(callback_count.load(AtomicOrdering::SeqCst), 1);

        let _ = std::fs::remove_file(path);
    }

    #[component]
    fn LogSearchPeerFrame(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut cancelled = hooks.use_state(|| 0usize);
        let mut selected = hooks.use_state(|| 0usize);
        let mut matching = summary("peer-match", None, None, "/repo");
        matching.first_prompt = "needle marker conversation".to_string();
        let mut other = summary("peer-other", None, None, "/repo");
        other.first_prompt = "unrelated peer conversation".to_string();
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: format!("peer-cancelled={} selected={}", cancelled.get(), selected.get()))
                LogSelector(
                    logs: vec![matching, other],
                    max_height: 20usize,
                    force_width: Some(180usize),
                    show_all_projects: true,
                    on_cancel: move |_| cancelled.set(cancelled.get() + 1),
                    on_select: move |_| selected.set(selected.get() + 1),
                )
            }
        }
    }

    #[component]
    fn LogSearchPeerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
            &mut hooks,
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
        );
        let store =
            hooks.use_const(|| crate::state::store::AppStore::new(Default::default(), None));
        element! {
            ContextProvider(value: Context::owned(runtime)) {

                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    ContextProvider(value: Context::owned(store.clone())) {
                        FocusScope(handle_keys: false) { LogSearchPeerFrame }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn log_search_matches_official_empty_meta_backspace_paste_and_ctrl_c() {
        // Actual source LogSelector.tsx:231-250 useSearchInput options plus
        // complete hook are executed in consumer-search-peer-oracle.json.
        // Alt+Backspace on empty remains in search; a paste inserts the entire
        // chunk; Ctrl+C without onCancel is swallowed without clearing query.
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // The list footer wraps as CC's `<Text>` does; a wide terminal keeps
        // the whole source footer on one line, so the full-mode-transition
        // assertion below reads it in place.
        let (sender, receiver) = async_channel::unbounded();
        let mut app = element! { LogSearchPeerHarness };
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(receiver).with_size(180, 32),
        ));
        // Each step waits for the frame it acts on; a flow that stalls leaves
        // the test to the harness timeout, with the step it reached on
        // stderr.
        let mut step = 0usize;
        eprintln!("log search: step 0");
        loop {
            let canvas = frames.next().await;
            let last = canvas_text(&canvas.expect("LogSelector must stay mounted"));
            let search_line = last
                .lines()
                .find(|line| line.contains('⌕'))
                .unwrap_or_default();
            let reached = step;
            match step {
                0 if last.contains("unrelated peer conversation") => {
                    sender.send(press(KeyCode::Char('/'))).await.unwrap();
                    step = 1;
                }
                1 if shows_search_footer(&last) => {
                    let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Backspace);
                    key.modifiers = KeyModifiers::ALT;
                    sender.send(TerminalEvent::Key(key)).await.unwrap();
                    sender
                        .send(TerminalEvent::Paste("needle".to_string()))
                        .await
                        .unwrap();
                    step = 2;
                }
                2 if search_line.contains("needle")
                    && !last.contains("unrelated peer conversation") =>
                {
                    assert!(
                        shows_search_footer(&last),
                        "Meta+Backspace must not exit: {last}"
                    );
                    assert!(
                        last.contains("needle marker conversation"),
                        "paste must filter real logs: {last}"
                    );
                    sender.send(ctrl_char('c')).await.unwrap();
                    sender
                        .send(TerminalEvent::Paste(" marker".to_string()))
                        .await
                        .unwrap();
                    step = 3;
                }
                3 if search_line.contains("needle marker") => {
                    assert!(
                        shows_search_footer(&last),
                        "Ctrl+C must preserve search mode: {last}"
                    );
                    assert!(
                        last.contains("peer-cancelled=0 selected=0"),
                        "Ctrl+C must not commit/cancel: {last}"
                    );
                    sender.send(ctrl_char('n')).await.unwrap();
                    step = 4;
                }
                4 if !shows_search_footer(&last) && last.contains("Type to search") => {
                    assert!(
                        search_line.contains("needle marker"),
                        "Ctrl+N must retain query: {last}"
                    );
                    assert!(last.contains("peer-cancelled=0 selected=0"), "{last}");
                    break;
                }
                _ => {}
            }
            if step != reached {
                eprintln!("log search: step {step}");
            }
        }
        assert_eq!(step, 4);
    }
}
