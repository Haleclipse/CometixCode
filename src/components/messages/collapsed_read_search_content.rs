//! Maps to: CC `components/messages/CollapsedReadSearchContent.tsx`.
//!
//! The group carries what its tool uses were; what state each is in comes from
//! `lookups` and the in-progress set when the group renders, as in CC: the
//! expanded rows' loaders and result summaries, the summary's error dot, and
//! whether the group is active (`isActiveGroup`, computed by `MessageRow`).

use super::assistant_tool_use_message::{
    assistant_tool_use_parsed_input, assistant_tool_use_tag, render_tool_use_message,
    tool_use_display_name, tool_use_message_segments, tool_use_tag_element,
};
use super::grouped_tool_use_content::row_tool_result_block;
use super::user_tool_result_message::UserToolResultMessage;
use super::user_tool_result_message::utils::ToolRenderOptions;
use crate::components::ctrl_o_to_expand::use_ctrl_o_to_expand;
use crate::components::messages_list::MessageLookups;
use crate::components::tool_use_loader::ToolUseLoader;
use crate::types::message::{
    CollapsedReadSearchEntry, CollapsedReadSearchGroup, ToolUseProgressMessage,
};
use crate::utils::format::{format_duration, format_seconds_short};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;

/// CC `:30-33` — hold each ⤿ hint for a minimum duration so fast-completing
/// tool calls are actually readable instead of flickering past in one frame.
const MIN_HINT_DISPLAY_MS: u64 = 700;

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[derive(Default, Props)]
pub struct CollapsedReadSearchContentProps {
    pub message: Option<CollapsedReadSearchGroup>,
    pub add_margin: bool,
    /// CC `inProgressToolUseIDs` (`:37`).
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    /// CC `shouldAnimate` (`:38`).
    pub should_animate: bool,
    /// CC prop (`:39`). Not part of the expansion decision here (see
    /// `expand_by_default`); still threaded to the per-entry renderers below.
    pub verbose: bool,
    pub is_transcript_mode: bool,
    /// @cometix offset: no CC counterpart. Outside the transcript screen it
    /// takes the place of CC's verbose gate (`:229`): when true, render
    /// per-tool rows instead of the one-line summary; `verbose` does not take
    /// part in it. The transcript screen expands regardless, as CC's does
    /// (`Message.tsx:274`). Default true (factory `expandCollapsedReadSearch`,
    /// `AppState.expand_collapsed_read_search`).
    pub expand_by_default: bool,
    /// CC `tools` (`:40`).
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// CC `lookups` (`:41`).
    pub lookups: Option<Arc<MessageLookups>>,
    /// CC `isActiveGroup` (`:43`).
    pub is_active_group: bool,
}

fn plain(text: impl ToString) -> StyledSegment {
    StyledSegment::new(text)
}

fn bold(text: impl ToString) -> StyledSegment {
    let mut segment = StyledSegment::new(text);
    segment.styles.bold = Some(true);
    segment
}

/// The summary line's parts (CC `nonMemParts` then `memParts`, `:327-569`):
/// each part is its `<Text>`'s segments, and every part after the first is led
/// by `", "`.
#[derive(Default)]
struct SummaryParts {
    segments: Vec<StyledSegment>,
    count: usize,
}

impl SummaryParts {
    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn push(&mut self, part: Vec<StyledSegment>) {
        if self.count > 0 {
            self.segments.push(plain(", "));
        }
        self.segments.extend(part);
        self.count += 1;
    }

    /// CC's verb pair choice: present tense while the group is active, past
    /// otherwise; capitalized when the part comes first.
    fn verb<'a>(
        &self,
        active: bool,
        active_first: &'a str,
        active_next: &'a str,
        past_first: &'a str,
        past_next: &'a str,
    ) -> &'a str {
        match (active, self.is_empty()) {
            (true, true) => active_first,
            (true, false) => active_next,
            (false, true) => past_first,
            (false, false) => past_next,
        }
    }

    /// CC `pushPart` (`:332-340`) — the git outcomes' verbs capitalize their
    /// first letter when they lead.
    fn push_git(&mut self, verb: &str, body: Vec<StyledSegment>) {
        let verb = if self.is_empty() {
            let mut chars = verb.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        } else {
            verb.to_string()
        };
        let mut part = vec![plain(format!("{verb} "))];
        part.extend(body);
        self.push(part);
    }

    /// `{verb} <Text bold>{count}</Text> {noun}`.
    fn push_count(&mut self, verb: &str, count: usize, singular: &str, plural: &str) {
        let noun = if count == 1 { singular } else { plural };
        self.push(vec![
            plain(format!("{verb} ")),
            bold(count),
            plain(format!(" {noun}")),
        ]);
    }
}

/// The counts a group's summary shows, each only ever increasing over the
/// life of its row (CC `:150-172` `max*CountRef`): the debounce timer causes
/// extra re-renders at arbitrary times, and during a brief "invisible window"
/// in the streaming executor a count can dip, which causes jitter.
#[derive(Clone, Copy, Default)]
struct MaxCounts {
    read: usize,
    search: usize,
    list: usize,
    mcp: usize,
    bash: usize,
}

/// CC `VerboseToolUse` `:75-79`: the result summary renders only when the raw
/// `toolUseResult` parses under the tool's own `outputSchema` (gate at
/// `:107`). Each collapsible tool's parse is its own UI module's; ToolSearch
/// and REPL results have no parse in this port and pass (seam).
fn tool_output_parses(tool_name: &str, raw: Option<&serde_json::Value>) -> bool {
    let Some(raw) = raw else {
        return false;
    };
    match tool_name.to_ascii_lowercase().as_str() {
        "read" => crate::tools::file_read_tool::parse_output(
            &crate::tools::file_read_tool::javascript_runtime_value(raw),
        )
        .is_some(),
        "grep" => crate::tools::grep_tool::ui::parse_output(raw).is_some(),
        "glob" => crate::tools::glob_tool::ui::parse_output(raw).is_some(),
        "bash" => crate::tools::bash_tool::ui::parse_output(raw).is_some(),
        "powershell" => crate::tools::powershell_tool::ui::parse_output(raw).is_some(),
        // Memory-file writes and edits (`collapseReadSearch.ts:164-174`).
        "edit" => crate::tools::file_edit_tool::ui::parse_output(raw).is_some(),
        "write" => crate::tools::file_write_tool::ui::parse_output(raw).is_some(),
        // `MCPTool.ts:17-18`: `outputSchema = z.string()`.
        name if name.starts_with("mcp__") => raw.is_string(),
        _ => true,
    }
}

/// CC `:142` `toolUseIds.some(id => lookups.erroredToolUseIDs.has(id))` — the
/// summary loader's `isError` (`:575`), which keeps its dot steady instead of
/// blinking.
fn any_tool_errored(tool_use_ids: &[String], lookups: Option<&MessageLookups>) -> bool {
    lookups.is_some_and(|lookups| {
        tool_use_ids
            .iter()
            .any(|id| lookups.errored_tool_use_ids.contains(id.as_str()))
    })
}

#[derive(Default, Props)]
struct VerboseToolUseProps {
    tool_name: String,
    input: Option<serde_json::Value>,
    tool_use_id: Option<String>,
    tools: Arc<Vec<crate::types::tools::Tool>>,
    lookups: Option<Arc<MessageLookups>>,
    in_progress_tool_use_ids: Arc<HashSet<String>>,
    should_animate: bool,
    verbose: bool,
}

/// Maps to: CC `CollapsedReadSearchContent.tsx:46-117` `VerboseToolUse` — one
/// tool use of an expanded group: the loader, then one `<Text>` of the bold
/// facing name and the tool's `(renderToolUseMessage)` wrapping together, the
/// tag beside it, and, once it resolved without error, the tool's result
/// summary below. No queued/running progress line: that belongs to the
/// main-screen tool row, not to this one.
///
/// @cometix offset: CC renders the name and result with `verbose: true`
/// (`:85`, `:109-113`), since there the row exists only under `--verbose` or on
/// the transcript screen. These rows show by default here (`expand_by_default`),
/// so both follow the session's `verbose`: copying `true` would give every
/// default main-screen Read its absolute path and line range, and every Bash
/// command its untruncated text.
#[component]
fn VerboseToolUse(props: &VerboseToolUseProps) -> impl Into<AnyElement<'static>> {
    // CC `:63-69`: a tool not in the pool renders nothing (the REPL primitive
    // fallback has no counterpart; this port has no REPL mode). A tool whose
    // facing name is empty — ToolSearch — still draws its loader row.
    if crate::types::tools::find_tool_by_name(&props.tools, &props.tool_name).is_none() {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }
    let id = props.tool_use_id.as_deref().unwrap_or_default();
    let lookups = props.lookups.as_deref();
    // CC `:71-73`.
    let is_resolved = lookups.is_some_and(|lookups| lookups.resolved_tool_use_ids.contains(id));
    let is_error = lookups.is_some_and(|lookups| lookups.errored_tool_use_ids.contains(id));
    let is_in_progress = props.in_progress_tool_use_ids.contains(id);
    // CC `:81-86`: the facing name, message and tag read the parsed input;
    // a failed parse leaves the message and tag out but keeps the name.
    let input = props
        .input
        .as_ref()
        .and_then(|raw| assistant_tool_use_parsed_input(&props.tool_name, raw));
    let user_facing_name = tool_use_display_name(&props.tool_name, input.as_ref());
    let tool_use_message = input
        .as_ref()
        .and_then(|input| {
            render_tool_use_message(
                &props.tool_name,
                input,
                ToolRenderOptions {
                    verbose: props.verbose,
                    ..ToolRenderOptions::default()
                },
            )
        })
        .unwrap_or_default();
    let mut header = vec![StyledSegment::new(user_facing_name)];
    header[0].styles.bold = Some(true);
    header.extend(
        tool_use_message_segments(
            &props.tool_name,
            input.as_ref(),
            &tool_use_message,
            props.verbose,
        )
        .unwrap_or_default(),
    );
    let tag = input
        .as_ref()
        .and_then(|input| assistant_tool_use_tag(&props.tool_name, Some(input)));
    // CC `:75-79`, `:107-115`.
    let result = (is_resolved && !is_error)
        .then(|| lookups.and_then(|lookups| lookups.tool_result_by_tool_use_id.get(id)))
        .flatten()
        .and_then(row_tool_result_block)
        .filter(|tool_result| {
            tool_output_parses(&props.tool_name, tool_result.tool_use_result.as_ref())
        })
        .map(|tool_result| {
            element! {
                UserToolResultMessage(
                    tool_name: props.tool_name.clone(),
                    is_error: false,
                    content: tool_result.content.clone(),
                    tool_use_result: tool_result.tool_use_result.clone(),
                    verbose: props.verbose,
                )
            }
        });

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                ToolUseLoader(
                    should_animate: props.should_animate && is_in_progress,
                    is_unresolved: !is_resolved,
                    is_error: is_error,
                )
                Text(segments: Some(header))
                #(tool_use_tag_element(tag))
            }
            #(result)
        }
    }
    .into_any()
}

/// Maps to: CC `components/messages/CollapsedReadSearchContent.tsx:120-619`
/// `CollapsedReadSearchContent`.
#[component]
pub fn CollapsedReadSearchContent(
    props: &CollapsedReadSearchContentProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // The summary row's `<CtrlOToExpand />` (CC `:589`), read before any
    // return; it joins the row's text so it wraps with it.
    let ctrl_o_to_expand = use_ctrl_o_to_expand(&mut hooks);
    let theme = *hooks.use_context::<Theme>();
    let message = props.message.clone().unwrap_or_default();
    let is_active_group = props.is_active_group;
    let lookups = props.lookups.as_deref();
    let tool_use_ids =
        crate::utils::collapse_read_search::tool_use_ids_from_collapsed_group(&message)
            .map(str::to_string)
            .collect::<Vec<_>>();
    let any_error = any_tool_errored(&tool_use_ids, lookups);
    let has_memory_ops = message.memory_search_count > 0
        || message.memory_read_count > 0
        || message.memory_write_count > 0;
    // CC `:145-147`, under `feature('TEAMMEM')`.
    let has_team_memory_ops = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TeamMem,
    ) && super::team_mem_collapsed::check_has_team_mem_ops(&message);

    // CC `:150-172`.
    let mut max_counts = hooks.use_ref(MaxCounts::default);
    let counts = {
        let previous = *max_counts.read();
        let next = MaxCounts {
            read: previous.read.max(message.read_count),
            search: previous.search.max(message.search_count),
            list: previous.list.max(message.list_count),
            mcp: previous.mcp.max(message.mcp_call_count),
            bash: previous.bash.max(message.bash_count),
        };
        max_counts.set(next);
        next
    };
    let is_fullscreen = crate::utils::fullscreen::is_fullscreen_env_enabled();
    // CC `:176-181` — read live (no max-ref): 0 until results arrive, then it
    // only grows.
    let git_op_bash_count = message.git_op_bash_count;
    let bash_count = if is_fullscreen {
        counts.bash.saturating_sub(git_op_bash_count)
    } else {
        0
    };
    // CC `:183-190` (`replCount` is always 0 in a collapsed group,
    // `collapseReadSearch.ts:710-712`).
    let has_non_memory_ops = counts.search > 0
        || counts.read > 0
        || counts.list > 0
        || counts.mcp > 0
        || bash_count > 0
        || git_op_bash_count > 0;

    // CC `:192-201`, `:226`. The group's hint is CC's `latestDisplayHint`
    // (written by the collapse pass, `collapseReadSearch.ts:810-880`), so the
    // `readFilePaths`/`searchArgs` fallback never applies. The REPL tool's
    // live hint (`:204-224`) needs `repl_tool_call` progress, which this
    // port's progress union does not carry.
    let incoming_hint = (!message.hint.is_empty()).then(|| message.hint.clone());
    let displayed_hint = crate::hooks::use_min_display_time::use_min_display_time(
        &mut hooks,
        incoming_hint,
        std::time::Duration::from_millis(MIN_HINT_DISPLAY_MS),
    );

    // CC `:229` expands on `verbose`, which `Message.tsx:274` passes as
    // `verbose || isTranscriptMode`: the transcript screen always expands.
    // @cometix offset: elsewhere the expand switch takes `verbose`'s place, so
    // `--verbose` alone does not expand a group on the prompt screen.
    let show_expanded = props.expand_by_default || props.is_transcript_mode;

    if show_expanded {
        // CC `:228-285`.
        return element! {
            View(flex_direction: FlexDirection::Column) {
                #(message.verbose_entries.iter().map(|entry| {
                    let CollapsedReadSearchEntry::ToolUse { tool_name, input, tool_use_id } = entry;
                    element! {
                        VerboseToolUse(
                            tool_name: tool_name.clone(),
                            input: input.clone(),
                            tool_use_id: tool_use_id.clone(),
                            tools: Arc::clone(&props.tools),
                            lookups: props.lookups.clone(),
                            in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
                            should_animate: props.should_animate,
                            verbose: props.verbose,
                        )
                    }
                }))
                #((!message.hook_infos.is_empty()).then(|| {
                    let hook_count = message.hook_count;
                    let noun = if hook_count == 1 { "hook" } else { "hooks" };
                    element! {
                        View(flex_direction: FlexDirection::Column) {
                            Text(
                                content: format!(
                                    "  ⎿  Ran {hook_count} PreToolUse {noun} ({})",
                                    format_seconds_short(message.hook_total_ms.unwrap_or(0)),
                                ),
                                color: theme.inactive,
                            )
                            #(message.hook_infos.iter().map(|info| element! {
                                Text(
                                    content: format!(
                                        "     ⎿ {} ({})",
                                        info.command.as_deref().unwrap_or_default(),
                                        format_seconds_short(info.duration_ms.unwrap_or(0)),
                                    ),
                                    color: theme.inactive,
                                )
                            }))
                        }
                    }
                }))
                #(relevant_memories(&message, theme))
            }
        }
        .into_any();
    }

    // CC `:290-294`.
    if !has_memory_ops && !has_team_memory_ops && !has_non_memory_ops {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    // CC `:296-325` — the slowest in-progress shell command's progress, after
    // 2s, on the hint's last line. CC also reads `powershell_progress`
    // (`:307-310`); this port has no PowerShell progress variant (seam).
    let shell_progress_suffix = if is_fullscreen && is_active_group {
        let slowest = tool_use_ids
            .iter()
            .filter(|id| props.in_progress_tool_use_ids.contains(id.as_str()))
            .filter_map(|id| {
                match lookups?
                    .progress_messages_by_tool_use_id
                    .get(id.as_str())?
                    .last()?
                {
                    ToolUseProgressMessage::BashProgress {
                        elapsed_time_seconds,
                        total_lines,
                        ..
                    } => Some((*elapsed_time_seconds, *total_lines)),
                    _ => None,
                }
            })
            .fold(
                None::<(u64, usize)>,
                |slowest, (elapsed, lines)| match slowest {
                    Some((max, _)) if elapsed <= max => slowest,
                    _ => Some((elapsed, lines)),
                },
            );
        match slowest {
            Some((elapsed, lines)) if elapsed >= 2 => {
                let time = format_duration(elapsed * 1000);
                if lines > 0 {
                    format!(
                        " ({time} · {lines} {})",
                        if lines == 1 { "line" } else { "lines" }
                    )
                } else {
                    format!(" ({time})")
                }
            }
            _ => String::new(),
        }
    } else {
        String::new()
    };

    // CC `:327-569`.
    use crate::tools::shared::git_operation_tracking::{BranchAction, CommitKind, PrAction};
    let mut parts = SummaryParts::default();
    if is_fullscreen {
        for (kind, verb) in [
            (CommitKind::Committed, "committed"),
            (CommitKind::Amended, "amended commit"),
            (CommitKind::CherryPicked, "cherry-picked"),
        ] {
            let shas = message
                .commits
                .iter()
                .filter(|commit| commit.kind == kind)
                .map(|commit| commit.sha.clone())
                .collect::<Vec<_>>();
            if !shas.is_empty() {
                parts.push_git(verb, vec![bold(shas.join(", "))]);
            }
        }
        if !message.pushes.is_empty() {
            let mut branches = Vec::new();
            for push in &message.pushes {
                if !branches.contains(&push.branch) {
                    branches.push(push.branch.clone());
                }
            }
            parts.push_git("pushed to", vec![bold(branches.join(", "))]);
        }
        for branch in &message.branches {
            let verb = match branch.action {
                BranchAction::Merged => "merged",
                BranchAction::Rebased => "rebased onto",
            };
            parts.push_git(verb, vec![bold(&branch.reference)]);
        }
        for pr in &message.prs {
            let verb = match pr.action {
                PrAction::Created => "created",
                PrAction::Edited => "edited",
                PrAction::Merged => "merged",
                PrAction::Commented => "commented on",
                PrAction::Closed => "closed",
                PrAction::Ready => "marked ready",
            };
            let body = match pr.url.as_deref() {
                Some(url) => crate::components::pr_badge::pr_badge_segments(
                    pr.number, url, None, true, &theme, None,
                ),
                None => vec![bold(format!("PR #{}", pr.number))],
            };
            parts.push_git(verb, body);
        }
    }
    if counts.search > 0 {
        let verb = parts.verb(
            is_active_group,
            "Searching for",
            "searching for",
            "Searched for",
            "searched for",
        );
        parts.push_count(verb, counts.search, "pattern", "patterns");
    }
    if counts.read > 0 {
        let verb = parts.verb(is_active_group, "Reading", "reading", "Read", "read");
        parts.push_count(verb, counts.read, "file", "files");
    }
    if counts.list > 0 {
        let verb = parts.verb(is_active_group, "Listing", "listing", "Listed", "listed");
        parts.push_count(verb, counts.list, "directory", "directories");
    }
    if counts.mcp > 0 {
        let server_label = if message.mcp_server_names.is_empty() {
            "MCP".to_string()
        } else {
            message
                .mcp_server_names
                .iter()
                .map(|name| name.strip_prefix("claude.ai ").unwrap_or(name).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let verb = parts.verb(
            is_active_group,
            "Querying",
            "querying",
            "Queried",
            "queried",
        );
        let mut part = vec![plain(format!("{verb} {server_label}"))];
        if counts.mcp > 1 {
            part.extend([plain(" "), bold(counts.mcp), plain(" times")]);
        }
        parts.push(part);
    }
    if is_fullscreen && bash_count > 0 {
        let verb = parts.verb(is_active_group, "Running", "running", "Ran", "ran");
        parts.push_count(verb, bash_count, "bash command", "bash commands");
    }
    if message.memory_read_count > 0 {
        let verb = parts.verb(
            is_active_group,
            "Recalling",
            "recalling",
            "Recalled",
            "recalled",
        );
        parts.push_count(verb, message.memory_read_count, "memory", "memories");
    }
    if message.memory_search_count > 0 {
        let verb = parts.verb(
            is_active_group,
            "Searching",
            "searching",
            "Searched",
            "searched",
        );
        parts.push(vec![plain(format!("{verb} memories"))]);
    }
    if message.memory_write_count > 0 {
        let verb = parts.verb(is_active_group, "Writing", "writing", "Wrote", "wrote");
        parts.push_count(verb, message.memory_write_count, "memory", "memories");
    }
    // CC `:582-588`, under `feature('TEAMMEM')`.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TeamMem,
    ) {
        for part in super::team_mem_collapsed::team_mem_count_parts(
            &message,
            is_active_group,
            !parts.is_empty(),
        ) {
            parts.push(part);
        }
    }
    let mut summary = parts.segments;
    if is_active_group {
        summary.push(plain("…"));
    }
    // CC `:589` `{' '}<CtrlOToExpand />` — itself a `<Text dimColor>`, absent
    // in a subagent or virtual list.
    if let Some(hint) = ctrl_o_to_expand {
        summary.push(plain(" "));
        let mut hint = plain(hint);
        hint.styles.color = Some(theme.inactive);
        summary.push(hint);
    }

    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
        ) {
            View(flex_direction: FlexDirection::Row) {
                #(if is_active_group {
                    // CC `:575`: the summary loader is `shouldAnimate`
                    // literally — the prop only reaches the expanded entries.
                    element! {
                        ToolUseLoader(should_animate: true, is_unresolved: true, is_error: any_error)
                    }
                    .into_any()
                } else {
                    element! { View(min_width: 2u32, flex_shrink: 0.0f32) }.into_any()
                })
                // CC `:579` `<Text dimColor={!isActiveGroup}>` — the theme's
                // inactive color over the whole line.
                Text(
                    segments: Some(summary),
                    color: (!is_active_group).then_some(theme.inactive),
                )
            }
            // CC `:592-609`.
            #(displayed_hint.filter(|_| is_active_group).map(|hint| {
                let lines = hint.split('\n').map(str::to_string).collect::<Vec<_>>();
                let last = lines.len().saturating_sub(1);
                element! {
                    View(flex_direction: FlexDirection::Row) {
                        View(width: 5u32, flex_shrink: 0.0f32) {
                            Text(content: "  ⎿  ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                        }
                        View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
                            #(lines.into_iter().enumerate().map(|(index, line)| {
                                let content = if index == last {
                                    format!("{line}{shell_progress_suffix}")
                                } else {
                                    line
                                };
                                element! { Text(content: content, color: theme.inactive) }
                            }))
                        }
                    }
                }
            }))
            // CC `:610-616`.
            #(message.hook_total_ms.filter(|ms| *ms > 0).map(|ms| {
                let hook_count = message.hook_count;
                let noun = if hook_count == 1 { "hook" } else { "hooks" };
                element! {
                    Text(
                        content: format!("  ⎿  Ran {hook_count} PreToolUse {noun} ({})", format_seconds_short(ms)),
                        color: theme.inactive,
                    )
                }
            }))
        }
    }
    .into_any()
}

/// CC `:271-282` — the expanded group's recalled memories, each under
/// `⎿  Recalled <name>` with a top margin, its content indented below.
fn relevant_memories(
    message: &CollapsedReadSearchGroup,
    theme: Theme,
) -> Option<AnyElement<'static>> {
    (!message.relevant_memories.is_empty()).then(|| {
        element! {
            View(flex_direction: FlexDirection::Column) {
                #(message.relevant_memories.iter().map(|memory| element! {
                    View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                        Text(content: format!("  ⎿  Recalled {}", basename(&memory.path)), color: theme.inactive)
                        #((!memory.content.is_empty()).then(|| element! {
                            View(padding_left: 5u32) {
                                Ansi(content: memory.content.clone())
                            }
                        }))
                    }
                }))
            }
        }
        .into_any()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::RenderableMessage;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK};

    fn group(
        read_count: usize,
        search_count: usize,
        list_count: usize,
    ) -> CollapsedReadSearchGroup {
        CollapsedReadSearchGroup {
            read_count,
            search_count,
            list_count,
            ..Default::default()
        }
    }

    #[derive(Default)]
    struct Render {
        active: bool,
        expanded: bool,
        transcript: bool,
        verbose: bool,
        in_progress: Vec<&'static str>,
        lookups: MessageLookups,
        /// The tool pool; `None` is the base tools.
        tools: Option<Vec<crate::types::tools::Tool>>,
        /// Render width; `None` is wide enough that no line here wraps.
        width: Option<usize>,
    }

    fn render(message: CollapsedReadSearchGroup, options: Render) -> Canvas {
        let tools = Arc::new(
            options
                .tools
                .unwrap_or_else(crate::tools::get_all_base_tools),
        );
        let in_progress = Arc::new(
            options
                .in_progress
                .iter()
                .map(|id| id.to_string())
                .collect::<HashSet<_>>(),
        );
        let lookups = Arc::new(options.lookups);
        let (verbose, transcript, expanded, active) = (
            options.verbose,
            options.transcript,
            options.expanded,
            options.active,
        );
        // The expanded rows mount UserToolSuccessMessage, which reads AppState.
        let content = crate::state::app_state::test_app_state_root(move || {
            element! {
                CollapsedReadSearchContent(
                    message: Some(message.clone()),
                    add_margin: false,
                    in_progress_tool_use_ids: in_progress.clone(),
                    should_animate: true,
                    verbose: verbose,
                    is_transcript_mode: transcript,
                    expand_by_default: expanded,
                    tools: tools.clone(),
                    lookups: Some(lookups.clone()),
                    is_active_group: active,
                )
            }
            .into_any()
        });
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(content))
            }
        }
        .render(Some(options.width.unwrap_or(200)))
    }

    fn rendered_summary(message: CollapsedReadSearchGroup) -> String {
        render(message, Render::default()).to_string()
    }

    /// The canvas cell position of `needle` on the row holding it.
    fn locate(canvas: &Canvas, needle: &str) -> (usize, usize) {
        let text = canvas.to_string();
        let (y, row) = text
            .lines()
            .enumerate()
            .find(|(_, row)| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{text}"));
        (row[..row.find(needle).unwrap()].chars().count(), y)
    }

    fn read_use(id: &str, input: serde_json::Value) -> CollapsedReadSearchEntry {
        CollapsedReadSearchEntry::ToolUse {
            tool_name: "Read".to_string(),
            input: Some(input),
            tool_use_id: Some(id.to_string()),
        }
    }

    fn read_result_lookups(id: &str, is_error: bool) -> MessageLookups {
        let mut lookups = MessageLookups::default();
        lookups.resolved_tool_use_ids.insert(id.to_string());
        if is_error {
            lookups.errored_tool_use_ids.insert(id.to_string());
        }
        lookups.tool_result_by_tool_use_id.insert(
            id.to_string(),
            RenderableMessage::user_tool_result("result", id, "2\tfn main() {}", is_error)
                .with_tool_use_result(Some(serde_json::json!({
                    "type": "text",
                    "file": {
                        "filePath": "src/main.rs",
                        "content": "fn main() {}",
                        "numLines": 1,
                        "startLine": 2,
                        "totalLines": 4
                    }
                }))),
        );
        lookups
    }

    #[test]
    fn collapsed_summary_omits_zero_counts_and_uses_official_past_verbs() {
        assert!(
            rendered_summary(group(0, 1, 2))
                .contains("Searched for 1 pattern, listed 2 directories (ctrl+o to expand)")
        );
    }

    #[test]
    fn collapsed_summary_uses_present_tense_and_ellipsis_when_active() {
        let text = render(
            group(2, 1, 0),
            Render {
                active: true,
                ..Default::default()
            },
        )
        .to_string();
        assert!(
            text.contains("Searching for 1 pattern, reading 2 files… (ctrl+o to expand)"),
            "canvas=\n{text}"
        );
    }

    /// CC `:390-408,571-590`: counts are `<Text bold>`; the line is `<Text
    /// dimColor={!isActiveGroup}>`, the theme's inactive color rather than
    /// SGR dim, and `<CtrlOToExpand />` is a `<Text dimColor>` either way.
    #[test]
    fn collapsed_summary_bolds_counts_and_takes_the_inactive_color_like_official() {
        let theme = *crate::utils::theme::current();
        let idle = render(group(2, 0, 0), Render::default());
        let (x, y) = locate(&idle, "Read 2 files");
        let verb = idle.resolved_text_style(x, y).expect("verb style");
        let count = idle
            .resolved_text_style(x + "Read ".len(), y)
            .expect("count style");
        assert_eq!(verb.color, Some(theme.inactive));
        assert_ne!(verb.weight, Weight::Light, "{verb:?}");
        assert_eq!(count.weight, Weight::Bold);
        assert_eq!(count.color, Some(theme.inactive));

        let active = render(
            group(2, 0, 0),
            Render {
                active: true,
                ..Default::default()
            },
        );
        let (x, y) = locate(&active, "Reading 2 files");
        assert_eq!(active.resolved_text_style(x, y).expect("verb").color, None);
        let (hint_x, hint_y) = locate(&active, "(ctrl+o");
        assert_eq!(
            active
                .resolved_text_style(hint_x + 1, hint_y)
                .expect("hint")
                .color,
            Some(theme.inactive)
        );
    }

    #[test]
    fn collapsed_content_hides_a_group_with_nothing_to_count() {
        let mut message = group(0, 0, 0);
        message.verbose_entries = vec![CollapsedReadSearchEntry::ToolUse {
            tool_name: "ToolSearch".to_string(),
            input: None,
            tool_use_id: None,
        }];
        assert_eq!(render(message, Render::default()).to_string().trim(), "");
    }

    /// CC `:179-181,341-388,492-510`: the git outcomes and the bash count are
    /// drawn only with the fullscreen environment on — this port's anchor for
    /// that switch on the inline screen.
    #[test]
    fn collapsed_summary_leads_with_git_outcomes_only_under_the_fullscreen_switch() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut message = group(1, 0, 0);
        message.bash_count = 2;
        message.git_op_bash_count = 1;
        message.commits.push(
            crate::tools::shared::git_operation_tracking::GitCommitSummary {
                sha: "abc123".to_string(),
                kind: crate::tools::shared::git_operation_tracking::CommitKind::Committed,
            },
        );
        message
            .prs
            .push(crate::tools::shared::git_operation_tracking::GitPrSummary {
                number: 42,
                url: Some("https://github.com/o/r/pull/42".to_string()),
                action: crate::tools::shared::git_operation_tracking::PrAction::Created,
            });

        let on = {
            let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "1");
            render(message.clone(), Render::default())
        };
        let text = on.to_string();
        assert!(
            text.contains("Committed abc123, created PR #42, read 1 file, ran 1 bash command"),
            "canvas=\n{text}"
        );
        let (x, y) = locate(&on, "abc123");
        assert_eq!(
            on.resolved_text_style(x, y).expect("sha").weight,
            Weight::Bold
        );
        let (x, y) = locate(&on, "#42");
        assert_eq!(
            on.resolved_text_style(x, y).expect("pr").weight,
            Weight::Bold
        );

        let off = {
            let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
            render(message, Render::default()).to_string()
        };
        assert!(
            off.contains("Read 1 file (ctrl+o to expand)"),
            "canvas=\n{off}"
        );
        assert!(
            !off.contains("abc123") && !off.contains("bash"),
            "canvas=\n{off}"
        );
    }

    #[test]
    fn collapsed_summary_renders_mcp_server_counts_like_official() {
        let mut message = group(0, 0, 0);
        message.mcp_call_count = 2;
        message.mcp_server_names = vec!["claude.ai slack".to_string()];
        assert!(rendered_summary(message).contains("Queried slack 2 times (ctrl+o to expand)"));
    }

    #[test]
    fn collapsed_summary_renders_managed_memory_counts_after_non_memory_parts() {
        let mut message = group(1, 0, 0);
        message.memory_read_count = 1;
        message.memory_search_count = 1;
        message.memory_write_count = 2;
        assert!(rendered_summary(message).contains(
            "Read 1 file, recalled 1 memory, searched memories, wrote 2 memories (ctrl+o to expand)"
        ));
    }

    #[test]
    fn collapsed_summary_renders_team_memory_counts_after_memory_parts() {
        let mut message = group(0, 0, 0);
        message.memory_read_count = 1;
        message.team_memory_read_count = 2;
        message.team_memory_search_count = 1;
        message.team_memory_write_count = 1;
        assert!(rendered_summary(message).contains(
            "Recalled 1 memory, recalled 2 team memories, searched team memories, wrote 1 team memory (ctrl+o to expand)"
        ));
    }

    /// CC `:145-147`, `:292`: with `TEAMMEM` on (the production build) a group
    /// of team memory alone still renders.
    #[test]
    fn collapsed_summary_renders_a_team_memory_only_group() {
        let mut team_only = group(0, 0, 0);
        team_only.team_memory_write_count = 1;
        assert!(rendered_summary(team_only).contains("Wrote 1 team memory"));
    }

    /// Without `TEAMMEM` the team parts do not exist (CC `:145-147`,
    /// `:582-588`), and a group of team memory alone renders nothing
    /// (`:292-294`). Set before the component mounts.
    #[test]
    fn collapsed_summary_has_no_team_memory_parts_without_teammem() {
        let _team_mem = FeatureOverrideGuard::set(FeatureFlag::TeamMem, false);
        let mut message = group(0, 0, 0);
        message.memory_read_count = 1;
        message.team_memory_read_count = 2;
        let summary = rendered_summary(message);
        assert!(summary.contains("Recalled 1 memory (ctrl+o to expand)"));
        assert!(!summary.contains("team"));

        let mut team_only = group(0, 0, 0);
        team_only.team_memory_write_count = 1;
        assert_eq!(rendered_summary(team_only).trim(), "");
    }

    #[test]
    fn collapsed_content_renders_pre_tool_use_hook_timing_below_summary() {
        let mut message = group(1, 0, 0);
        message.hook_count = 2;
        message.hook_total_ms = Some(250);
        let text = rendered_summary(message);
        assert!(text.contains("Read 1 file"));
        assert!(text.contains("Ran 2 PreToolUse hooks (0.3s)"));
    }

    /// CC `:592-609`: the latest hint shows under the line only while the
    /// group is active; a finished group shows none.
    #[test]
    fn the_hint_shows_only_while_the_group_is_active() {
        let mut message = group(1, 0, 0);
        message.hint = "src/main.rs".to_string();
        let active = render(
            message.clone(),
            Render {
                active: true,
                ..Default::default()
            },
        )
        .to_string();
        assert!(active.contains("⎿  src/main.rs"), "canvas=\n{active}");
        let idle = render(message, Render::default()).to_string();
        assert!(!idle.contains("⎿  src/main.rs"), "canvas=\n{idle}");
    }

    /// CC `Message.tsx:274` passes `verbose || isTranscriptMode`, and `:229`
    /// expands on it: the transcript screen shows the per-tool rows even with
    /// the expand switch off, where the prompt screen shows the summary.
    #[test]
    fn the_transcript_screen_expands_with_the_switch_off() {
        let mut message = group(1, 0, 0);
        message.verbose_entries = vec![read_use(
            "toolu_read",
            serde_json::json!({"file_path":"src/main.rs"}),
        )];
        let transcript = render(
            message.clone(),
            Render {
                transcript: true,
                verbose: true,
                lookups: read_result_lookups("toolu_read", false),
                ..Default::default()
            },
        )
        .to_string();
        assert!(
            transcript.contains("Read(src/main.rs)"),
            "canvas=\n{transcript}"
        );
        assert!(!transcript.contains("Read 1 file"), "canvas=\n{transcript}");

        let prompt = render(
            message,
            Render {
                verbose: true,
                lookups: read_result_lookups("toolu_read", false),
                ..Default::default()
            },
        )
        .to_string();
        assert!(
            prompt.contains("Read 1 file (ctrl+o to expand)"),
            "canvas=\n{prompt}"
        );
        assert!(!prompt.contains("Read(src/main.rs)"), "canvas=\n{prompt}");
    }

    /// CC `:142`: the group's error is any of its tool uses errored, read from
    /// `lookups` when it renders.
    #[test]
    fn a_groups_error_is_read_from_lookups() {
        let ids = vec!["toolu_ok".to_string(), "toolu_err".to_string()];
        assert!(any_tool_errored(
            &ids,
            Some(&read_result_lookups("toolu_err", true))
        ));
        assert!(!any_tool_errored(
            &ids,
            Some(&read_result_lookups("toolu_err", false))
        ));
        assert!(!any_tool_errored(&ids, None));
    }

    /// CC `:296-325`: under the fullscreen switch, an active group's hint
    /// carries the slowest in-progress shell command's progress after 2s —
    /// and nothing with the switch off, below 2s, or for a shell that is no
    /// longer in progress.
    #[test]
    fn the_hint_carries_the_slowest_running_shells_progress_under_the_fullscreen_switch() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let progress = |elapsed: u64, lines: usize| ToolUseProgressMessage::BashProgress {
            output: String::new(),
            full_output: String::new(),
            elapsed_time_seconds: elapsed,
            total_lines: lines,
            total_bytes: None,
            task_id: None,
            timeout_ms: None,
        };
        let mut message = group(0, 2, 0);
        message.hint = "$ rg needle".to_string();
        message.verbose_entries = ["toolu_a", "toolu_b"]
            .into_iter()
            .map(|id| CollapsedReadSearchEntry::ToolUse {
                tool_name: "Bash".to_string(),
                input: Some(serde_json::json!({"command": "rg needle"})),
                tool_use_id: Some(id.to_string()),
            })
            .collect();
        let hint_line = |switch: &str, in_progress: Vec<&'static str>, b_elapsed: u64| {
            let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", switch);
            let mut lookups = MessageLookups::default();
            lookups
                .progress_messages_by_tool_use_id
                .insert("toolu_a".to_string(), vec![progress(1, 0)]);
            lookups.progress_messages_by_tool_use_id.insert(
                "toolu_b".to_string(),
                vec![progress(0, 0), progress(b_elapsed, 3)],
            );
            let text = render(
                message.clone(),
                Render {
                    active: true,
                    in_progress,
                    lookups,
                    ..Default::default()
                },
            )
            .to_string();
            text.lines()
                .find(|line| line.contains('⎿'))
                .unwrap_or_else(|| panic!("no hint line:\n{text}"))
                .trim_end()
                .to_string()
        };

        assert_eq!(
            hint_line("1", vec!["toolu_a", "toolu_b"], 5),
            "  ⎿  $ rg needle (5s · 3 lines)"
        );
        assert_eq!(
            hint_line("0", vec!["toolu_a", "toolu_b"], 5),
            "  ⎿  $ rg needle"
        );
        assert_eq!(
            hint_line("1", vec!["toolu_a", "toolu_b"], 1),
            "  ⎿  $ rg needle"
        );
        assert_eq!(hint_line("1", vec!["toolu_a"], 5), "  ⎿  $ rg needle");
    }

    /// CC `:571-590`: the summary `<Text>` sits after the 2-wide loader slot,
    /// so its wrapped lines continue in that column; CC `:592-605`: the hint's
    /// wrapped lines continue under the text after the 5-wide `⎿` gutter.
    #[test]
    fn wrapped_summary_and_hint_lines_keep_their_columns() {
        let mut message = group(2, 1, 3);
        message.hint = "src/components/messages/collapsed_read_search_content.rs".to_string();
        let text = render(
            message,
            Render {
                active: true,
                width: Some(30),
                ..Default::default()
            },
        )
        .to_string();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let hint_at = lines
            .iter()
            .position(|line| line.contains('⎿'))
            .unwrap_or_else(|| panic!("no hint line:\n{text}"));
        assert!(hint_at >= 2, "the summary should wrap:\n{text}");
        for line in &lines[1..hint_at] {
            assert!(
                line.starts_with("  ") && !line.starts_with("   "),
                "summary continuation {line:?}:\n{text}"
            );
        }
        assert!(hint_at + 1 < lines.len(), "the hint should wrap:\n{text}");
        for line in &lines[hint_at + 1..] {
            assert!(
                line.starts_with("     ") && !line.starts_with("      "),
                "hint continuation {line:?}:\n{text}"
            );
        }
    }

    /// CC `VerboseToolUse` (`:46-117`): an expanded row is the loader, the
    /// bold name with `(renderToolUseMessage)`, and the result summary once
    /// resolved without error — each state read from `lookups` and the
    /// in-progress set, with no queued/running progress line. The header
    /// follows the session's `verbose` (the `expand_by_default` extension;
    /// CC's rows exist only where it is on).
    #[test]
    fn expanded_rows_read_their_state_and_result_from_lookups_like_official() {
        let theme = *crate::utils::theme::current();
        let input = serde_json::json!({"file_path":"src/main.rs","offset":2,"limit":3});
        let mut message = group(1, 0, 0);
        message.verbose_entries = vec![read_use("toolu_read", input)];
        let expanded = |lookups: MessageLookups, in_progress: Vec<&'static str>| {
            render(
                message.clone(),
                Render {
                    expanded: true,
                    in_progress,
                    lookups,
                    ..Default::default()
                },
            )
        };

        let verbose = render(
            message.clone(),
            Render {
                expanded: true,
                verbose: true,
                lookups: read_result_lookups("toolu_read", false),
                ..Default::default()
            },
        )
        .to_string();
        assert!(
            verbose.contains("Read(src/main.rs · lines 2-4)"),
            "canvas=\n{verbose}"
        );

        let done = expanded(read_result_lookups("toolu_read", false), Vec::new());
        let text = done.to_string();
        assert!(text.contains("Read(src/main.rs)"), "canvas=\n{text}");
        assert!(text.contains("Read 1 line"), "canvas=\n{text}");
        let (_, y) = locate(&done, "Read(");
        assert_eq!(
            done.resolved_text_style(0, y).expect("dot").color,
            Some(theme.success)
        );

        let running = expanded(MessageLookups::default(), vec!["toolu_read"]).to_string();
        assert!(running.contains("Read(src/main.rs)"), "canvas=\n{running}");
        assert!(!running.contains("Read 1 line"), "canvas=\n{running}");
        assert!(
            !running.contains("Waiting…") && !running.contains("Running…"),
            "canvas=\n{running}"
        );

        let failed = expanded(read_result_lookups("toolu_read", true), Vec::new());
        let text = failed.to_string();
        assert!(!text.contains("Read 1 line"), "canvas=\n{text}");
        let (_, y) = locate(&failed, "Read(");
        assert_eq!(
            failed.resolved_text_style(0, y).expect("dot").color,
            Some(theme.error)
        );
    }

    /// CC `:63-69`: a tool use whose tool is not in the pool draws nothing;
    /// ToolSearch, whose facing name is empty and whose
    /// `renderToolUseMessage` is null, still draws its loader.
    #[test]
    fn expanded_rows_follow_the_tool_pool() {
        let mut message = group(1, 0, 0);
        message.verbose_entries = vec![read_use(
            "toolu_read",
            serde_json::json!({"file_path":"src/main.rs"}),
        )];
        let outside = render(
            message,
            Render {
                expanded: true,
                tools: Some(Vec::new()),
                ..Default::default()
            },
        )
        .to_string();
        assert_eq!(outside.trim(), "", "canvas=\n{outside}");

        let mut message = group(0, 0, 0);
        message.read_count = 1;
        message.verbose_entries = vec![CollapsedReadSearchEntry::ToolUse {
            tool_name: "ToolSearch".to_string(),
            input: Some(serde_json::json!({"query": "select:Foo", "max_results": 5})),
            tool_use_id: Some("toolu_search".to_string()),
        }];
        let loader_only = render(
            message,
            Render {
                expanded: true,
                tools: Some(vec![
                    crate::tools::tool_search_tool::tool_search_tool_schema(),
                ]),
                ..Default::default()
            },
        )
        .to_string();
        assert_eq!(
            loader_only.trim(),
            crate::constants::figures::BLACK_CIRCLE,
            "canvas=\n{loader_only}"
        );
    }

    /// CC `:94-104`: an expanded row's `<Text>` follows the 2-wide loader, so
    /// its wrapped lines continue in that column.
    #[test]
    fn a_wrapped_expanded_row_continues_after_the_loader() {
        let mut message = group(1, 0, 0);
        message.verbose_entries = vec![read_use(
            "toolu_read",
            serde_json::json!({"file_path":"src/components/messages/collapsed_read_search_content.rs"}),
        )];
        let text = render(
            message,
            Render {
                expanded: true,
                width: Some(30),
                ..Default::default()
            },
        )
        .to_string();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert!(lines.len() >= 2, "the row should wrap:\n{text}");
        assert!(lines[0].contains("Read("), "canvas=\n{text}");
        for line in &lines[1..] {
            assert!(
                line.starts_with("  ") && !line.starts_with("   "),
                "continuation {line:?}:\n{text}"
            );
        }
    }

    #[test]
    fn collapsed_content_expanded_renders_hook_details_and_ansi_relevant_memory() {
        let mut message = group(1, 0, 0);
        message.hook_count = 1;
        message.hook_total_ms = Some(250);
        message.hook_infos = vec![crate::types::message::StopHookInfo {
            command: Some("echo hook".to_string()),
            prompt_text: None,
            duration_ms: Some(150),
            output: None,
            error: None,
            prevented_continuation: false,
        }];
        message.relevant_memories = vec![crate::types::message::RelevantMemory {
            header: None,
            limit: None,
            path: "/repo/CLAUDE.md".to_string(),
            content: "\x1b[31mhot\x1b[0m plain".to_string(),
            mtime_ms: None,
        }];
        let canvas = render(
            message,
            Render {
                expanded: true,
                ..Default::default()
            },
        );
        let text = canvas.to_string();
        assert!(!text.contains("Read 1 file"));
        assert!(text.contains("Ran 1 PreToolUse hook (0.3s)"));
        assert!(text.contains("echo hook (0.1s)"));
        assert!(text.contains("Recalled CLAUDE.md"));
        assert!(text.contains("hot plain"));
        let (x, y) = locate(&canvas, "hot plain");
        assert_eq!(
            canvas.resolved_text_style(x, y).expect("ansi").color,
            Some(Color::DarkRed)
        );
    }

    #[test]
    fn verbose_true_without_expand_switch_renders_summary_row_not_per_tool_rows() {
        // Pins the `@cometix offset` single-source rule:
        // `verbose` alone must NOT expand the group into per-tool rows.
        let mut message = group(1, 0, 0);
        message.verbose_entries = vec![read_use(
            "toolu_read_pin",
            serde_json::json!({"file_path":"src/main.rs"}),
        )];
        let text = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                CollapsedReadSearchContent(
                    message: Some(message),
                    verbose: true,
                    expand_by_default: false,
                )
            }
        }
        .render(None)
        .to_string();
        assert!(
            text.contains("Read 1 file (ctrl+o to expand)"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("Read("), "canvas=\n{text}");
    }

    #[derive(Default, Props)]
    struct GroupSequenceProps {
        groups: Vec<CollapsedReadSearchGroup>,
    }

    /// Renders `groups[i]` in one mounted content; each F9 advances `i`.
    #[component]
    fn GroupSequence(
        props: &GroupSequenceProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut index = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::F(9),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                index.set(index.get() + 1);
            }
        });
        let message = props.groups[index.get().min(props.groups.len() - 1)].clone();
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: format!("step {}", index.get()))
                CollapsedReadSearchContent(message: Some(message))
            }
        }
    }

    /// CC `:150-172`: a count the group shows never goes back down while its
    /// row stays mounted.
    #[test]
    fn a_count_that_dips_keeps_its_highest_value_like_official() {
        futures::executor::block_on(async {
            use futures::StreamExt;
            let (keys, events) = futures::channel::mpsc::unbounded();
            let mut app = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    GroupSequence(groups: vec![group(3, 0, 0), group(2, 0, 0)])
                }
            };
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events)));
            let first = frames.next().await.expect("a frame").to_string();
            assert!(first.contains("Read 3 files"), "frame=\n{first}");
            keys.unbounded_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::F(9),
            )))
            .unwrap();
            loop {
                let frame = frames.next().await.expect("a frame").to_string();
                if frame.contains("step 1") {
                    assert!(frame.contains("Read 3 files"), "frame=\n{frame}");
                    break;
                }
            }
        });
    }
}
