//! Maps to: CC components/PromptInput/ (21 files)
//! CC data flow:
//!   PromptInput owns: input, cursorOffset, exitMessage, suggestions
//!   PromptInput passes to children:
//!     → Footer: exitMessage, suppressHint
//!     → SuggestionList: suggestions, selectedSuggestion
//!     → BaseTextInput: inputState, invert, focus
//! Hooks extracted to crate::hooks/:
//!   use_double_press — time-based double-tap (CC useDoublePress)
//!   use_exit_on_ctrl_cd_with_keybindings — Ctrl-C/D exit flow (CC useExitOnCtrlCDWithKeybindings)
//!   use_text_input        — readline editing + cursor model (CC useTextInput)
//!   use_arrow_key_history — Up/Down prompt history (CC useArrowKeyHistory)
//!   use_history_search    — Ctrl-R reverse search (CC useHistorySearch)
//!   use_typeahead         — suggestion engine (CC useTypeahead)
//! Prompt chrome:
//!   main-screen input row maps to CC's <Box borderStyle="round"
//!   borderLeft={false} borderRight={false} width="100%">, not Divider.

pub mod footer_layout_wake;
pub mod history_search_input;
pub mod input_modes;
pub mod input_paste;
pub mod issue_flag_banner;
pub mod notifications;
pub mod prompt_input_footer;
pub mod prompt_input_footer_left_side;
pub mod prompt_input_footer_suggestions;
pub mod prompt_input_help_menu;
pub mod prompt_input_mode_indicator;
pub mod prompt_input_queued_commands;
pub mod prompt_input_stash_notice;
pub mod sandbox_prompt_footer_hint;
pub mod shimmered_input;
pub mod use_maybe_truncate_input;
pub mod use_prompt_input_placeholder;
pub mod use_show_fast_icon_hint;
pub mod use_swarm_banner;
pub mod utils;
pub mod voice_indicator;

use crate::commands::Command;
use crate::commands::fast::FastModePicker;
use crate::components::base_text_input::{BaseInputState, BaseTextInput};
use crate::components::bridge_dialog::BridgeDialog;
use crate::components::global_search_dialog::GlobalSearchDialog;
use crate::components::history_search_dialog::HistorySearchDialog;
use crate::components::model_picker::{ModelEffortLevel, ModelPicker};
use crate::components::prompt_input::input_modes::PromptInputMode;
use crate::components::prompt_input::prompt_input_help_menu::{
    PromptInputHelpMenu, prompt_input_help_menu_height,
};
use crate::components::prompt_input::prompt_input_mode_indicator::PromptInputModeIndicator;
use crate::components::prompt_input::prompt_input_queued_commands::PromptInputQueuedCommands;
use crate::components::prompt_input::prompt_input_stash_notice::PromptInputStashNotice;
use crate::components::quick_open_dialog::QuickOpenDialog;
#[cfg(test)]
use crate::components::tasks::background_tasks_dialog::BackgroundTaskCategory;
use crate::components::tasks::background_tasks_dialog::BackgroundTasksDialog;
use crate::components::teams::teams_dialog::TeamsDialog;
use crate::components::thinking_toggle::ThinkingToggle;
use crate::components::vim_text_input::{VimMode, VimTextInput};
use crate::hooks::notifs::external_editor_hint::{
    ApiKeyVerificationStatus, external_editor_hint_notification_from_state,
};
use crate::hooks::use_api_key_verification::VerificationStatus;
use crate::hooks::use_arrow_key_history::use_arrow_key_history;
use crate::hooks::use_double_press::use_double_press;
use crate::hooks::use_history_search::{UseHistorySearchOptions, use_history_search};
use crate::hooks::use_input_buffer::{UseInputBufferProps, UseInputBufferResult, use_input_buffer};
use crate::hooks::use_text_input::{HistoryDirection, UseTextInputOptions, use_text_input};
use crate::hooks::use_typeahead::{SuggestionKind, use_typeahead};
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{
    use_keybinding, use_keybindings, use_register_keybinding_context,
};
use crate::state::app_state::use_app_state;
use crate::state::app_state_store::FooterItem;
use crate::tools::agent_tool::agent_color_manager::parse_agent_color_name;
use crate::types::permissions::PermissionMode;
use crate::utils::process_env::JsTruthy as _;
use crate::utils::prompt_editor::{EditorResult, ExternalEditorRuntime};
use crate::utils::prompt_history;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::{Theme, ThemeColorKey};
use iocraft::prelude::*;
use prompt_input_footer_suggestions::SuggestionList;
use std::collections::BTreeMap;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

const PROMPT_CHAR: &str = "❯";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptDeferredAction {
    Stash,
    ExternalEditor,
    Newline,
    Undo,
    Submit,
    SubmitSuggestion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VimPendingCommand {
    Delete,
    Replace,
}

fn delete_vim_logical_line(value: &str, cursor_offset: usize) -> (String, usize) {
    let offset = crate::utils::cursor::clamp_cursor(value, cursor_offset);
    let start = value[..offset].rfind('\n').map_or(0, |index| index + 1);
    let end = value[offset..]
        .find('\n')
        .map_or(value.len(), |index| offset + index + 1);
    let mut next = value.to_string();
    next.replace_range(start..end, "");
    let next_offset = start.min(next.len());
    (next, next_offset)
}

#[derive(Clone, Debug)]
struct PromptStash {
    text: String,
    cursor_offset: usize,
    mode: PromptInputMode,
    pasted_contents: std::collections::BTreeMap<usize, input_paste::PastedContent>,
}

/// Maps to CC `PromptInput.tsx:598-619` `cachedTeams` — the team behind the
/// footer's teams pill, derived from `teamContext` with no filesystem I/O:
/// none when swarms are off, in in-process mode (which navigates teammates
/// with Shift+Up/Down instead), or without a `teamContext`. The dialog reads
/// its teammates from the team file itself.
fn prompt_cached_teams(
    team_context: Option<&crate::hooks::use_inbox_poller::InboxPollerTeamContext>,
) -> Vec<crate::utils::team_discovery::TeamSummary> {
    if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        return Vec::new();
    }
    if crate::utils::swarm::backends::registry::is_in_process_enabled() {
        return Vec::new();
    }
    let Some(team_context) = team_context else {
        return Vec::new();
    };
    vec![crate::utils::team_discovery::TeamSummary {
        name: team_context.team_name.clone(),
        member_count: prompt_team_member_count(Some(team_context)),
        running_count: 0,
        idle_count: 0,
    }]
}

/// Maps to CC `TeamStatus.tsx` — the pill counts `teamContext.teammates`
/// other than the team lead.
fn prompt_team_member_count(
    team_context: Option<&crate::hooks::use_inbox_poller::InboxPollerTeamContext>,
) -> usize {
    team_context.map_or(0, |team_context| {
        team_context
            .teammates
            .values()
            .filter(|teammate| teammate.name != crate::utils::swarm::constants::TEAM_LEAD_NAME)
            .count()
    })
}

/// Maps to CC PromptInput.tsx `getBorderColor()`.
fn prompt_border_color(mode: PromptInputMode, theme: &Theme) -> Color {
    if mode == PromptInputMode::Bash {
        return theme.bash_border;
    }
    crate::utils::teammate::get_teammate_color()
        .and_then(|name| parse_agent_color_name(&name))
        .map(|color| theme.color(color.theme_key()))
        .unwrap_or(theme.prompt_border)
}

/// Maps to CC PromptInput.tsx `buildBorderText(showFastIcon,
/// showFastIconHint, fastModeCooldown)`.
fn build_fast_border_text(
    show_fast_icon: bool,
    show_fast_icon_hint: bool,
    fast_mode_cooldown: bool,
    theme: &Theme,
) -> Option<BorderText> {
    show_fast_icon.then(|| {
        // CC `PromptInput.tsx:3166-3168`: `${getFastIconString(true,
        // fastModeCooldown)} ${chalk.dim('/fast')}`.
        let fast_segment = if show_fast_icon_hint {
            format!(
                "{} {}",
                crate::components::fast_icon::get_fast_icon_string(true, fast_mode_cooldown, theme),
                chalk::Chalk::new().dim().apply("/fast")
            )
        } else {
            crate::components::fast_icon::get_fast_icon_string(true, fast_mode_cooldown, theme)
        };
        BorderText {
            content: format!(" {fast_segment} "),
            position: BorderTextPosition::Top,
            align: BorderTextAlign::End,
            offset: 0,
        }
    })
}

/// Maps to CC PromptInput.tsx `showFastIcon`.
fn should_show_fast_icon(
    feature_enabled: bool,
    user_enabled: bool,
    available: bool,
    cooldown: bool,
) -> bool {
    feature_enabled && user_enabled && (available || cooldown)
}

/// Maps to: PromptInput.tsx `imageRefPositions` — `[Image #N]` chip ranges as
/// UTF-8 byte offsets (Cometix cursor unit).
fn image_ref_positions(value: &str) -> Vec<(usize, usize)> {
    prompt_history::parse_references(value)
        .into_iter()
        .filter(|r| r.match_text.starts_with("[Image"))
        .map(|r| (r.index, r.index + r.match_text.len()))
        .collect()
}

/// Maps to: PromptInput.tsx useEffect that snaps a caret strictly inside an
/// image chip to the nearer boundary (up/down / click landings). Kept local to
/// PromptInput — not Cursor.snapOutOfImageRef (word-motion `toward` API).
fn snap_cursor_inside_image_ref(
    value: &str,
    cursor_offset: usize,
    positions: &[(usize, usize)],
) -> usize {
    let offset = crate::utils::cursor::clamp_cursor(value, cursor_offset);
    if let Some(&(start, end)) = positions
        .iter()
        .find(|&&(start, end)| offset > start && offset < end)
    {
        let mid = (start + end) / 2;
        return if offset < mid { start } else { end };
    }
    offset
}

/// Maps to: PromptInput.tsx `combinedHighlights`.
fn combined_highlights(
    value: &str,
    cursor_offset: usize,
    slash_command_triggers: &[std::ops::Range<usize>],
) -> Vec<shimmered_input::TextHighlight> {
    let mut highlights = Vec::new();
    let rainbow = [
        (ThemeColorKey::RainbowRed, ThemeColorKey::RainbowRedShimmer),
        (
            ThemeColorKey::RainbowOrange,
            ThemeColorKey::RainbowOrangeShimmer,
        ),
        (
            ThemeColorKey::RainbowYellow,
            ThemeColorKey::RainbowYellowShimmer,
        ),
        (
            ThemeColorKey::RainbowGreen,
            ThemeColorKey::RainbowGreenShimmer,
        ),
        (
            ThemeColorKey::RainbowBlue,
            ThemeColorKey::RainbowBlueShimmer,
        ),
        (
            ThemeColorKey::RainbowIndigo,
            ThemeColorKey::RainbowIndigoShimmer,
        ),
        (
            ThemeColorKey::RainbowViolet,
            ThemeColorKey::RainbowVioletShimmer,
        ),
    ];
    // Keyword ranges in UTF-16 units, each rainbow-coloured by its offset in
    // the word (`getRainbowColor(i - trigger.start)`).
    let mut keyword_ranges: Vec<(usize, usize)> = Vec::new();
    // CC `:735-738`, `:953-967`: ultrathink (`\bultrathink\b`) under
    // `isUltrathinkEnabled()`.
    if crate::utils::thinking::is_ultrathink_enabled() {
        for trigger in crate::utils::thinking::find_thinking_trigger_positions(value) {
            let start = value[..trigger.start].encode_utf16().count();
            let end = start + value[trigger.start..trigger.end].encode_utf16().count();
            keyword_ranges.push((start, end));
        }
    }
    // CC `:969-981` (ultraplan) sits under `feature('ULTRAPLAN')`, off in the
    // production build and not ported. CC `:750-755`, `:984-994`:
    // ultrareview under `isUltrareviewEnabled()`.
    if crate::commands::review::ultrareview_enabled::is_ultrareview_enabled() {
        for trigger in crate::utils::ultraplan::keyword::find_ultrareview_trigger_positions(value) {
            keyword_ranges.push((trigger.start, trigger.end));
        }
    }
    for (start, end) in keyword_ranges {
        for index in start..end {
            let (color, shimmer) = rainbow[(index - start) % rainbow.len()];
            highlights.push(shimmered_input::TextHighlight {
                start: index,
                end: index + 1,
                color: Some(color),
                dim_color: false,
                inverse: false,
                shimmer_color: Some(shimmer),
                priority: 10,
            });
        }
    }
    // Maps to: CC PromptInput.tsx:904-912 — only the validated triggers.
    for trigger in slash_command_triggers {
        highlights.push(shimmered_input::TextHighlight {
            start: value[..trigger.start].encode_utf16().count(),
            end: value[..trigger.end].encode_utf16().count(),
            color: Some(ThemeColorKey::Suggestion),
            dim_color: false,
            inverse: false,
            shimmer_color: None,
            priority: 5,
        });
    }
    // Invert the [Image #N] chip when the cursor is at chip.start (the
    // "selected" state) so backspace-to-delete is visually obvious.
    // Highlight ranges are UTF-16 for ShimmeredInput; cursor compare uses
    // UTF-8 byte offsets like Cometix editing.
    let cursor = crate::utils::cursor::clamp_cursor(value, cursor_offset);
    for &(start, end) in &image_ref_positions(value) {
        if cursor == start {
            highlights.push(shimmered_input::TextHighlight {
                start: value[..start].encode_utf16().count(),
                end: value[..end].encode_utf16().count(),
                color: None,
                dim_color: false,
                inverse: true,
                shimmer_color: None,
                priority: 8,
            });
        }
    }
    // Maps to: PromptInput.tsx combinedHighlights "btw" branch (solid yellow).
    for trigger in crate::utils::side_question::find_btw_trigger_positions(value) {
        highlights.push(shimmered_input::TextHighlight {
            start: value[..trigger.start].encode_utf16().count(),
            end: value[..trigger.end].encode_utf16().count(),
            color: Some(ThemeColorKey::Warning),
            dim_color: false,
            inverse: false,
            shimmer_color: None,
            priority: 15,
        });
    }
    highlights
}

fn prompt_text_input_columns(total_columns: u16) -> usize {
    // Maps exactly to PromptInput.tsx `textInputColumns = columns - 3` for the
    // external build (Buddy companion reservation is intentionally absent).
    // Cursor::from_text then reserves one further cell, as CC Cursor.fromText
    // constructs MeasuredText with `columns - 1`.
    (total_columns as usize).saturating_sub(3).max(1)
}

/// Maps to CC `PromptInput.tsx` `insertWithSpacing` used by quick/global search.
fn insert_search_dialog_text(
    mut input: State<String>,
    mut cursor_offset: State<usize>,
    text: String,
) {
    let mut current = input.read().clone();
    let offset = crate::utils::cursor::clamp_cursor(&current, cursor_offset.get());
    let preceding_is_space = current
        .get(..offset)
        .and_then(|prefix| prefix.chars().next_back())
        .is_none_or(char::is_whitespace);
    let insertion = if preceding_is_space {
        text
    } else {
        format!(" {text}")
    };
    current.insert_str(offset, &insertion);
    cursor_offset.set(offset + insertion.len());
    input.set(current);
}

/// The search dialogs' `insertWithSpacing` (CC `:2807-2810`) through
/// `insertTextAtCursor` (`:1653-1661`): the undo push, then the insertion.
fn insert_search_dialog_text_at_cursor(
    input: State<String>,
    cursor_offset: State<usize>,
    pasted_contents: State<std::collections::BTreeMap<usize, input_paste::PastedContent>>,
    input_buffer: UseInputBufferResult,
    text: String,
) {
    input_buffer.push_to_buffer(
        input.read().clone(),
        cursor_offset.get(),
        pasted_contents.read().clone(),
    );
    insert_search_dialog_text(input, cursor_offset, text);
}

fn restore_stash_or_clear(
    mut input: State<String>,
    mut cursor_offset: State<usize>,
    mut pasted_contents: State<std::collections::BTreeMap<usize, input_paste::PastedContent>>,
    mut stashed_prompt: State<Option<PromptStash>>,
    mut input_mode: State<PromptInputMode>,
) {
    let stash = stashed_prompt.read().clone();
    if let Some(stash) = stash {
        input.set(stash.text);
        cursor_offset.set(stash.cursor_offset);
        pasted_contents.set(stash.pasted_contents);
        input_mode.set(stash.mode);
        stashed_prompt.set(None);
    } else {
        input.set(String::new());
        cursor_offset.set(0);
        pasted_contents.set(std::collections::BTreeMap::new());
        input_mode.set(PromptInputMode::Prompt);
    }
}

/// Input handed to the agent in view: CC logs it (`PromptInput.tsx:1455`) and
/// the REPL's `onAgentSubmit` clears the input, its cursor and the undo
/// buffer (`REPL.tsx:4798-4800`). The leader's history and stash stay as they
/// are — those belong to the leader's `onSubmit` (`REPL.tsx:4473-4486`).
fn hand_input_to_agent(
    mut input: State<String>,
    mut cursor_offset: State<usize>,
    input_buffer: UseInputBufferResult,
) {
    crate::services::analytics::log_event(
        "tengu_transcript_input_to_teammate",
        serde_json::json!({}),
    );
    input.set(String::new());
    cursor_offset.set(0);
    input_buffer.clear_buffer();
}

/// The undo push of CC's `onChange` (`PromptInput.tsx:1148-1203`), given the
/// input, cursor and pasted contents the change was made from (CC's render
/// values) and the changed value: none for the `?` toggle (`:1150-1154`) or a
/// mode character typed at the start (`:1170-1173`); the state before the
/// change when a mode-prefixed value replaces an empty input (`:1175-1181`)
/// or the processed value differs from the input (`:1188-1193`).
fn push_on_change(
    input_buffer: UseInputBufferResult,
    input: &str,
    cursor_offset: usize,
    pasted_contents: &std::collections::BTreeMap<usize, input_paste::PastedContent>,
    value: &str,
) {
    if on_change_pushes(input, cursor_offset, value) {
        input_buffer.push_to_buffer(input.to_string(), cursor_offset, pasted_contents.clone());
    }
}

/// Whether CC's `onChange` reaches a `pushToBuffer` for `value`, changed
/// from `input` with the cursor at `cursor_offset`.
fn on_change_pushes(input: &str, cursor_offset: usize, value: &str) -> bool {
    if value == "?" {
        return false;
    }
    // `value.length === input.length + 1`, in UTF-16 units.
    let is_single_char_insertion = value.encode_utf16().count() == input.encode_utf16().count() + 1;
    let inserted_at_start = cursor_offset == 0;
    if inserted_at_start
        && input_modes::get_mode_from_input(value) != input_modes::HistoryMode::Prompt
    {
        if is_single_char_insertion {
            return false;
        }
        if input.is_empty() {
            return true;
        }
    }
    input != value.replace('\t', "    ")
}

/// Maps to CC `PromptInput.tsx:534-542` `setCoordinatorTaskIndex` — the value
/// or an updater of the previous one; an unchanged index returns `prev`.
fn set_coordinator_task_index(
    store: &crate::state::store::AppStore,
    update: impl FnOnce(i32) -> i32,
) {
    store.set_state(|prev| {
        let next = update(prev.coordinator_task_index);
        if next == prev.coordinator_task_index {
            return crate::state::store::UpdateDecision::Same(());
        }
        let mut state = (**prev).clone();
        state.coordinator_task_index = next;
        crate::state::store::UpdateDecision::Replace {
            next: Arc::new(state),
            result: (),
        }
    });
}

/// Maps to CC `PromptInput.tsx:1845-1883`, `handleCycleMode`'s first branch:
/// while a teammate is viewed with agent swarms on, its permission mode
/// cycles instead of the leader's, from the leader's context with the
/// teammate's mode. Returns whether it did.
fn cycle_viewed_teammate_permission_mode(
    app_store: Option<&crate::state::store::AppStore>,
) -> bool {
    let Some(store) = app_store else {
        return false;
    };
    if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        return false;
    }
    let state = store.get();
    let Some(teammate) = crate::state::selectors::get_viewed_teammate_task(&state) else {
        return false;
    };
    let teammate_task_id = teammate.task_id.clone();
    let mut teammate_context = (*state.tool_permission_context).clone();
    teammate_context.mode = teammate.permission_mode;
    let next_mode = crate::utils::permissions::get_next_permission_mode::get_next_permission_mode(
        &teammate_context,
    );
    crate::services::analytics::log_event(
        "tengu_mode_cycle",
        serde_json::json!({ "to": next_mode }),
    );
    store.set_state(|prev| {
        let Some(task) = prev.tasks.get(&teammate_task_id).and_then(|task| {
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
        }) else {
            return crate::state::store::UpdateDecision::Same(());
        };
        if task.permission_mode == next_mode {
            return crate::state::store::UpdateDecision::Same(());
        }
        let mut task = task.clone();
        task.permission_mode = next_mode;
        let mut next = (**prev).clone();
        std::sync::Arc::make_mut(&mut next.tasks).insert(
            teammate_task_id.clone(),
            std::sync::Arc::new(crate::tasks::types::TaskState::InProcessTeammate(task)),
        );
        crate::state::store::UpdateDecision::Replace {
            next: std::sync::Arc::new(next),
            result: (),
        }
    });
    true
}

fn external_editor_api_key_status(status: VerificationStatus) -> ApiKeyVerificationStatus {
    match status {
        VerificationStatus::Valid => ApiKeyVerificationStatus::Valid,
        VerificationStatus::Invalid => ApiKeyVerificationStatus::Invalid,
        VerificationStatus::Missing => ApiKeyVerificationStatus::Missing,
        VerificationStatus::Loading | VerificationStatus::Error => {
            ApiKeyVerificationStatus::Unknown
        }
    }
}

/// Maps to: CC `PromptInput.tsx:1515-1519` `showPromptSuggestion`, over the
/// hook's `suggestion`.
fn show_prompt_suggestion(
    suggestion: Option<&str>,
    prompt_mode: bool,
    has_typeahead: bool,
    viewing_agent: bool,
) -> bool {
    prompt_mode && !has_typeahead && suggestion.truthy().is_some() && !viewing_agent
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptSubmission {
    pub text: String,
    pub pasted_contents: std::collections::BTreeMap<usize, input_paste::PastedContent>,
    /// Maps to: CC `onSubmit(..., { fromKeybinding: true })`.
    pub from_keybinding: bool,
    /// Maps to: CC `onSubmit`'s `speculationAccept` (`REPL.tsx:4245-4249`),
    /// which PromptInput passes when the suggestion's running speculation is
    /// accepted (`PromptInput.tsx:1367-1380`).
    pub speculation_accept: Option<SpeculationAccept>,
}

/// Maps to: CC `speculationAccept` (`REPL.tsx:4245-4249`): the speculation
/// and the session's saved time as PromptInput saw them. Its `setAppState`
/// member is the REPL's own store here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeculationAccept {
    pub state: crate::state::app_state_store::ActiveSpeculationState,
    pub speculation_session_time_saved_ms: u64,
}

/// Maps to: CC `onAgentSubmit(input, task, helpers)` (`PromptInput.tsx:290-294`):
/// the input and the agent in view — an in-process teammate or a named
/// local agent, both members of the task union. The helpers' reset is
/// PromptInput's own here, done as the input is handed over.
#[derive(Clone, Debug)]
pub struct AgentSubmission {
    pub input: String,
    pub task: std::sync::Arc<crate::tasks::types::TaskState>,
}

/// Maps to: CC `PromptInput.tsx:1452-1453` `getActiveAgentForInput(store.getState())`:
/// the task whose transcript is in view, when input goes to an agent rather
/// than the leader.
fn active_agent_task(
    app_store: Option<&crate::state::store::AppStore>,
) -> Option<std::sync::Arc<crate::tasks::types::TaskState>> {
    let state = app_store?.get();
    let task_id = match crate::state::selectors::get_active_agent_for_input(&state) {
        crate::state::selectors::ActiveAgentForInput::Leader => return None,
        crate::state::selectors::ActiveAgentForInput::Viewed { task } => task.task_id.clone(),
        crate::state::selectors::ActiveAgentForInput::NamedAgent { task } => task.task_id.clone(),
    };
    state.tasks.get(&task_id).cloned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptInputTextUpdate {
    pub revision: u64,
    pub text: String,
    /// CC REPL restoreMessageSync's independently optional state updates.
    pub mode: Option<PromptInputMode>,
    pub pasted_contents: Option<BTreeMap<usize, input_paste::PastedContent>>,
    pub cursor_offset: Option<usize>,
}

#[derive(Default, Props)]
pub struct PromptInputProps<'a> {
    /// Maps to: CC `PromptInputProps.debug`, forwarded from REPL launch props.
    pub debug: bool,
    /// Maps to: CC `PromptInputProps.apiKeyStatus`, owned by REPL's
    /// `useApiKeyVerification` hook.
    pub api_key_status: VerificationStatus,
    /// Maps to: CC `PromptInput.tsx:239` `autoUpdaterResult` — REPL-owned
    /// state (REPL.tsx:1408), prop-drilled to Footer → Notifications.
    pub auto_updater_result: Option<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `PromptInput.tsx:238` `onAutoUpdaterResult` — REPL
    /// `setAutoUpdaterResult` (REPL.tsx:6829).
    pub on_auto_updater_result: Handler<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `PromptInput.tsx:229,317` `ideSelection` — REPL-owned state
    /// (REPL.tsx:1111), prop-drilled to Footer (`:3069`) → Notifications.
    pub ide_selection: Option<crate::hooks::use_ide_selection::IdeSelection>,
    /// Maps to: CC `PromptInput.tsx:237` `messages` prop (REPL-owned), passed
    /// through `PromptInputFooter` (`:3073`) to `Notifications` for its
    /// component-local tokenUsage derivation.
    pub messages: std::sync::Arc<Vec<crate::types::message::Message>>,
    /// CC `useTypeahead({ commands })` launch snapshot. Provider-less tests may
    /// omit it and use the same cwd-based resolver as `main.rs`.
    pub commands: Option<Arc<Vec<Command>>>,
    /// Initial controlled value seam. REPL owns the durable prompt snapshot so
    /// local-command unmount/remount cycles preserve unsent text.
    pub initial_input: Option<String>,
    /// Maps to: CC `PromptInputProps.onInputChange`. A shared `Handler` (not
    /// `HandlerMut`) so the text input's change event can call it directly,
    /// the way CC's `onChange` calls `onInputChange`.
    pub on_input_change: Handler<String>,
    /// Retained equivalent of REPL's controlled input/mode/paste/cursor state.
    /// Echoes edits with the same revision; only owner-initiated updates advance it.
    pub on_input_state_change: Handler<PromptInputTextUpdate>,
    /// Projects CC `useIsModalOverlayActive()` to the REPL-level dynamic
    /// command-keybinding owner.
    pub on_modal_overlay_change: HandlerMut<'a, bool>,
    /// Retained equivalents of CC's controlled-value and `insertTextRef` seams.
    /// A new revision applies each update exactly once.
    pub controlled_input: Option<PromptInputTextUpdate>,
    pub insert_text: Option<PromptInputTextUpdate>,
    /// Deterministic adapter seam for embedded owners and offline tests. Normal
    /// production reads the platform clipboard only after `chat:imagePaste`.
    pub clipboard_image_override: Option<crate::utils::image_paste::ClipboardImage>,
    /// Test/runtime override; normal production reads the configured editor mode.
    pub vim_enabled_override: Option<bool>,
    pub on_submit: HandlerMut<'a, PromptSubmission>,
    /// Maps to: CC `onAgentSubmit` (`PromptInput.tsx:290-297`): input typed
    /// while an agent is in view goes to that agent, not the leader.
    pub on_agent_submit: HandlerMut<'a, AgentSubmission>,
    pub on_exit: HandlerMut<'a, ()>,
    /// Maps to: CC `onShowMessageSelector` — empty-input double-Escape opens
    /// the rewind MessageSelector (PromptInput.tsx:1663).
    pub on_show_message_selector: HandlerMut<'a, ()>,
    pub is_local_command_ui_active: bool,
    pub is_loading: bool,
    /// Whether `messages` state already contains an assistant message. Used by
    /// the thinking-toggle mid-conversation confirmation gate.
    pub has_assistant_messages: bool,
    pub permission_mode: PermissionMode,
    /// Live team/agent projection consumed by the official swarm banner policy.
    /// Viewing-agent name/color are filled from `AppState.viewing_agent_task_id`
    /// inside PromptInput (CC `viewingAgentTaskId`), not passed as a prop.
    pub swarm_banner_input: use_swarm_banner::SwarmBannerInput,
    /// Shift+Tab intent callback. REPL owns the actual permission-mode cycle
    /// via `utils::permissions::get_next_permission_mode`.
    pub on_permission_mode_cycle: HandlerMut<'a, ()>,
    /// Maps to: CC `PromptInputProps.hasSuppressedDialogs` (PromptInput.tsx:301):
    /// permission prompts are queued but held back while the user types
    /// (REPL.tsx:2768-2775), so the prompt says it is waiting for them.
    pub has_suppressed_dialogs: bool,
    /// Maps to: CC `PromptInputProps.showBashesDialog` and
    /// `setShowBashesDialog` (PromptInput.tsx:271-272): the background tasks
    /// dialog this renders, its state the REPL's (REPL.tsx:2050-2056), which
    /// also opens it from Shift+Down. CC's string form, a task whose detail
    /// opens first, has no opener here.
    pub show_bashes_dialog: bool,
    pub set_show_bashes_dialog: Handler<bool>,
}

/// The part of CC's `onChange` (`PromptInput.tsx:1155-1161`) every edit made
/// through it runs: the help closes, and pending prompt suggestion and
/// speculation work is cancelled. The port's `onChange` callers are the text
/// input's change event and the edits CC routes through `onChange` but the
/// port makes in place: arrow-key history (`:1225-1231`), the footer's `x`
/// on the viewed agent (`:2379`), type-to-exit from a footer pill
/// (`:2451`), vim normal-mode edits (`VimTextInput`'s `onChange`) and the
/// character typed after an image chip (`useTextInput.ts:435`). Edits CC
/// makes through `trackAndSetInput` (`:382-388`) — Tab accepting the
/// suggestion, undo, stash, the queue pop, the history picker and search,
/// controlled updates — do not run it: a speculation keeps running for the
/// Enter that accepts it.
fn cancel_on_change(
    app_store: Option<&crate::state::store::AppStore>,
    mut help_open: iocraft::hooks::State<bool>,
) {
    // `:1155`.
    if help_open.get() {
        help_open.set(false);
    }
    // `:1160-1161`: `abortSpeculation(setAppState)` is synchronous.
    crate::services::prompt_suggestion::prompt_suggestion::abort_prompt_suggestion();
    if let Some(store) = app_store {
        crate::services::prompt_suggestion::speculation::abort_speculation_for_store(store);
    }
}

/// Maps to: CC PromptInput.tsx:1148-1203 `onChange` as the text input's
/// change event runs it: [`cancel_on_change`], then the reset every change
/// gets.
fn on_input_text_changed(
    app_store: Option<&crate::state::store::AppStore>,
    text: &str,
    prev_input: iocraft::hooks::State<String>,
    typeahead_selection_reset: iocraft::hooks::Ref<bool>,
    autocomplete_dismissed_input: iocraft::hooks::State<Option<String>>,
    help_open: iocraft::hooks::State<bool>,
) {
    cancel_on_change(app_store, help_open);
    on_input_text_replaced(
        text,
        prev_input,
        typeahead_selection_reset,
        autocomplete_dismissed_input,
    );
}

/// Any change to the input, typed or programmatic: the typeahead's selection
/// resets for the new text (CC's `useTypeahead` recomputes its suggestions
/// for every input) and a dismissed autocomplete may show again.
fn on_input_text_replaced(
    text: &str,
    mut prev_input: iocraft::hooks::State<String>,
    mut typeahead_selection_reset: iocraft::hooks::Ref<bool>,
    mut autocomplete_dismissed_input: iocraft::hooks::State<Option<String>>,
) {
    prev_input.set(text.to_string());
    typeahead_selection_reset.set(true);
    autocomplete_dismissed_input.set(None);
}

#[component]
pub fn PromptInput<'a>(
    props: &mut PromptInputProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to CC PromptInput.tsx: `input` + `cursorOffset` are controlled by
    // PromptInput and passed down into TextInput/useTextInput.
    let initial_commands_fallback = hooks.use_const({
        let provided = props.commands.clone();
        move || {
            provided.unwrap_or_else(|| {
                #[cfg(test)]
                {
                    Arc::new(crate::commands::declared_commands_for_tests())
                }
                #[cfg(not(test))]
                {
                    Arc::new(crate::commands::get_commands(
                        &crate::bootstrap::state::get_original_cwd(),
                    ))
                }
            })
        }
    });
    // Local launch commands are immutable, but `useMergedCommands` returns a
    // new Arc when live MCP prompts change. Current props must therefore win;
    // the const value is only the provider-less fallback, not a frozen copy of
    // the first merged command array.
    let commands = props.commands.clone().unwrap_or(initial_commands_fallback);
    // Maps to: CC PromptInput.tsx:367 `const [isAutoUpdating, setIsAutoUpdating]
    // = useState(false)` — PromptInput-local; the setter travels down as
    // `onChangeIsUpdating` (:3056) and the updater children's check loops
    // drive it (AutoUpdater.tsx:112/:170, NativeAutoUpdater.tsx:99/:166).
    let is_auto_updating = hooks.use_state(|| false);
    let on_change_is_updating: Handler<bool> = Handler::from(move |value: bool| {
        let mut is_auto_updating = is_auto_updating;
        is_auto_updating.set(value);
    });
    let app_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    // Maps to: CC `PromptInput.tsx:1031` — `const { addNotification,
    // removeNotification } = useNotifications()`, called ONCE at the top of the
    // component. React forbids a conditional hook call and so does iocraft;
    // the five scattered call sites this replaces included three inside
    // branches, which is a render-time "Unexpected hook type!" panic the moment
    // the hook owns a slot.
    let notifications = crate::context::notifications::use_notifications(&mut hooks);
    let initial_app_state = app_store.as_ref().map(|store| store.get());
    let prompt_suggestion_state =
        use_app_state(&mut hooks, |state| state.prompt_suggestion.clone());
    // CC `!viewingAgentTaskId` (`:1355-1360`, `:1519`): JS truthiness.
    let prompt_suggestion_viewing_agent = use_app_state(&mut hooks, |state| {
        state.viewing_agent_task_id.as_deref().truthy().is_some()
    });
    // CC `PromptInputQueuedCommands.tsx:96` — `!!s.viewingAgentTaskId`: any
    // viewed agent, teammate or local_agent, hides the queue preview.
    let queued_commands_viewing_agent =
        use_app_state(&mut hooks, |state| state.viewing_agent_task_id.is_some());
    // CC `:443`.
    let view_selection_mode = use_app_state(&mut hooks, |state| state.view_selection_mode);
    // The footer's tasks part and hints as its left side reads them, for the
    // height budget below.
    let footer_tasks_state = use_app_state(
        &mut hooks,
        prompt_input_footer_left_side::tasks_footer_state,
    );
    let footer_has_task_items =
        crate::hooks::use_tasks_v2::use_tasks_v2(&mut hooks).is_some_and(|tasks| !tasks.is_empty());
    // CC `:529` — the agent picked in the footer's team selector: 0 is the
    // leader, then the running teammates in name order.
    let teammate_footer_index = hooks.use_state(|| 0usize);
    let initial_model = initial_app_state
        .as_ref()
        .and_then(|state| state.main_loop_model.clone());
    let fast_mode_on = initial_app_state
        .as_ref()
        .is_some_and(|state| state.fast_mode);
    let fast_mode_feature_enabled = crate::utils::fast_mode::is_fast_mode_enabled();
    let fast_mode_cooldown =
        fast_mode_feature_enabled && crate::utils::fast_mode::is_fast_mode_cooldown();
    // Maps to CC PromptInput.tsx `showFastIcon`: user state alone is not
    // sufficient; the feature must be available (or currently cooling down).
    let show_fast_icon = should_show_fast_icon(
        fast_mode_feature_enabled,
        fast_mode_on,
        crate::utils::fast_mode::is_fast_mode_available(),
        fast_mode_cooldown,
    );
    let fast_icon_hint =
        use_show_fast_icon_hint::use_show_fast_icon_hint(&mut hooks, show_fast_icon);
    let initial_input = props.initial_input.clone().unwrap_or_default();
    let initial_cursor_offset = initial_input.len();
    let mut input = hooks.use_state(move || initial_input);
    let mut cursor_offset = hooks.use_state(move || initial_cursor_offset);
    let mut input_mode = hooks.use_state(|| PromptInputMode::Prompt);
    let vim_enabled = props
        .vim_enabled_override
        .unwrap_or_else(utils::is_vim_mode_enabled);
    let mut vim_mode = hooks.use_state(|| VimMode::Insert);
    let mut vim_pending_command = hooks.use_state(|| Option::<VimPendingCommand>::None);
    let mut submit_count = hooks.use_state(|| 0usize);
    let mut pasted_contents = hooks.use_state(std::collections::BTreeMap::new);
    let mut last_controlled_revision = hooks.use_state(|| Option::<u64>::None);
    let mut last_insert_revision = hooks.use_state(|| Option::<u64>::None);
    if let Some(update) = props.controlled_input.as_ref() {
        if last_controlled_revision.get() != Some(update.revision) {
            input.set(update.text.clone());
            cursor_offset.set(crate::utils::cursor::clamp_cursor(
                &update.text,
                update.cursor_offset.unwrap_or(update.text.len()),
            ));
            if let Some(mode) = update.mode {
                input_mode.set(mode);
            }
            if let Some(contents) = &update.pasted_contents {
                pasted_contents.set(contents.clone());
            }
            last_controlled_revision.set(Some(update.revision));
        }
    }
    if let Some(update) = props.insert_text.as_ref() {
        if last_insert_revision.get() != Some(update.revision) {
            insert_search_dialog_text(input, cursor_offset, update.text.clone());
            last_insert_revision.set(Some(update.revision));
        }
    }
    // CC `:1128-1132`: the undo buffer.
    let input_buffer = use_input_buffer(
        &mut hooks,
        UseInputBufferProps {
            max_buffer_size: 50,
            debounce_ms: 1000,
        },
    );
    // The `cursorOffset` CC's `onChange` closure reads: the text input calls
    // its change handler after moving the cursor, so the cursor the edit was
    // made from is kept here — from each render, and after each change.
    let mut edit_cursor_offset = hooks.use_ref(|| initial_cursor_offset);
    let mut stashed_prompt = hooks.use_state(|| Option::<PromptStash>::None);
    let mut show_model_picker = hooks.use_state(|| false);
    let mut show_fast_mode_picker = hooks.use_state(|| false);
    let mut show_thinking_toggle = hooks.use_state(|| false);
    let mut is_external_editor_active = hooks.use_state(|| false);
    let mut editor_result = hooks.use_state(|| Option::<EditorResult>::None);
    let mut clipboard_image_result =
        hooks.use_state(|| Option::<Option<crate::utils::image_paste::ClipboardImage>>::None);
    use_maybe_truncate_input::use_maybe_truncate_input(
        &mut hooks,
        use_maybe_truncate_input::MaybeTruncateInputState {
            input,
            cursor_offset,
            pasted_contents,
        },
    );
    if input_mode.get() == PromptInputMode::Prompt && input.read().starts_with('!') {
        let value = input_modes::get_value_from_input(&input.read());
        input_mode.set(PromptInputMode::Bash);
        cursor_offset.set(cursor_offset.get().saturating_sub(1).min(value.len()));
        input.set(value);
    }
    let prev_input = hooks.use_state(|| String::new());
    let mut autocomplete_dismissed_input = hooks.use_state(|| Option::<String>::None);
    let mut should_submit_suggestion = hooks.use_state(|| false);
    let mut should_cycle_permission_mode = hooks.use_state(|| false);
    let mut should_stash = hooks.use_state(|| false);
    let mut should_open_external_editor = hooks.use_state(|| false);
    let mut should_insert_newline = hooks.use_state(|| false);
    let mut should_undo = hooks.use_state(|| false);
    let mut should_submit_action = hooks.use_state(|| false);
    let mut help_open = hooks.use_state(|| false);
    let mut show_quick_open = hooks.use_state(|| false);
    let mut show_global_search = hooks.use_state(|| false);
    let mut show_history_picker = hooks.use_state(|| false);
    let mut show_teams_dialog = hooks.use_state(|| false);
    let mut show_bridge_dialog = hooks.use_state(|| false);
    // PromptInput-scoped footer layout wake (L1, PORTING.md): created before
    // any dialog early-return so the hook slot order is stable; injected via
    // a narrow ContextProvider around the Footer subtree below. Producers
    // (memory 10s poll / sandbox subscription + decay / apiKeyHelper 1s poll)
    // bump it on visibility flips only; the bump wakes PromptInput without
    // touching AppStore.
    let footer_layout_wake = footer_layout_wake::use_footer_layout_wake(&mut hooks);
    // Maps to: CC `useAppState(s => s.footerSelection)` — AppState so pills
    // rendered outside PromptInput can read focus without prop-drilling.
    let raw_footer_selection = use_app_state(&mut hooks, |state| state.footer_selection);
    // Maps to: CC PromptInput `bridgeFooterVisible` — must match pill visibility
    // so bridge is not an invisible selection stop.
    let bridge_footer_visible = use_app_state(&mut hooks, |state| {
        state.repl_bridge_connected
            && (state.repl_bridge_explicit || state.repl_bridge_reconnecting)
    });
    let external_editor_hint_signature = hooks.use_state(|| Option::<String>::None);
    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    let editor_channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<String>()));
    let image_paste_channel = hooks.use_const(|| {
        Arc::new(async_channel::unbounded::<
            Option<crate::utils::image_paste::ClipboardImage>,
        >())
    });
    let deferred_action_channel =
        hooks.use_const(|| Arc::new(async_channel::unbounded::<PromptDeferredAction>()));
    let deferred_action_receiver = deferred_action_channel.1.clone();
    hooks.use_future(async move {
        while let Ok(action) = deferred_action_receiver.recv().await {
            // Input editing and action hooks subscribe independently. Let the
            // editing owner commit this key batch before reading its state.
            futures_timer::Delay::new(std::time::Duration::from_millis(5)).await;
            match action {
                PromptDeferredAction::Stash => should_stash.set(true),
                PromptDeferredAction::ExternalEditor => should_open_external_editor.set(true),
                PromptDeferredAction::Newline => should_insert_newline.set(true),
                PromptDeferredAction::Undo => should_undo.set(true),
                PromptDeferredAction::Submit => should_submit_action.set(true),
                PromptDeferredAction::SubmitSuggestion => should_submit_suggestion.set(true),
            }
        }
    });
    let image_paste_receiver = image_paste_channel.1.clone();
    hooks.use_future(async move {
        while let Ok(image) = image_paste_receiver.recv().await {
            clipboard_image_result.set(Some(image));
        }
    });
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok(current) = editor_receiver.recv().await {
            let result = match editor_runtime {
                Some(runtime) => runtime.edit_prompt(&current).await,
                None => EditorResult {
                    content: None,
                    error: Some("External editor is unavailable".to_string()),
                },
            };
            editor_result.set(Some(result));
        }
    });
    let completed_image_paste = { clipboard_image_result.read().clone() };
    if let Some(image) = completed_image_paste {
        clipboard_image_result.set(None);
        if let Some(image) = image {
            let id = pasted_contents
                .read()
                .keys()
                .next_back()
                .copied()
                .unwrap_or(0)
                + 1;
            let mut next = pasted_contents.read().clone();
            next.insert(
                id,
                input_paste::PastedContent::Image {
                    id,
                    media_type: Some(image.media_type),
                    data: Some(image.base64),
                    filename: Some("Pasted image".to_string()),
                    dimensions: image.dimensions,
                    source_path: None,
                },
            );
            // CC `:1580` → `insertTextAtCursor` (`:1653-1655`): the push takes
            // the pasted contents the paste was made from.
            input_buffer.push_to_buffer(
                input.read().clone(),
                cursor_offset.get(),
                pasted_contents.read().clone(),
            );
            pasted_contents.set(next);
            insert_search_dialog_text(input, cursor_offset, prompt_history::format_image_ref(id));
        } else {
            // CC `PromptInput.tsx:2105-2118`: `getShortcutDisplay` at the
            // miss, an SSH-specific message, immediate for one second.
            let shortcut_display = crate::keybindings::shortcut_format::get_shortcut_display(
                "chat:imagePaste",
                &ContextName::Chat,
                "ctrl+v",
            );
            let message = if crate::utils::env::is_ssh_session() {
                "No image found in clipboard. You're SSH'd; try scp?".to_string()
            } else {
                format!("No image found in clipboard. Use {shortcut_display} to paste images.")
            };
            let mut notifications = notifications.clone();
            notifications.add_notification(
                crate::context::notifications::Notification::text(
                    "no-image-in-clipboard",
                    message,
                    crate::context::notifications::NotificationPriority::Immediate,
                )
                .with_timeout_ms(1000),
            );
        }
    }
    let completed_editor = { editor_result.read().clone() };
    if let Some(result) = completed_editor {
        editor_result.set(None);
        is_external_editor_active.set(false);
        if let Some(error) = result.error {
            let mut notifications = notifications.clone();
            notifications.add_notification(
                crate::context::notifications::Notification::text(
                    "external-editor-error",
                    error,
                    crate::context::notifications::NotificationPriority::High,
                )
                .with_color(crate::context::notifications::NotificationColor::Warning),
            );
        } else if let Some(content) = result.content {
            if content != *input.read() {
                // CC `:1761-1763`.
                input_buffer.push_to_buffer(
                    input.read().clone(),
                    cursor_offset.get(),
                    pasted_contents.read().clone(),
                );
                cursor_offset.set(content.len());
                input.set(content);
            }
        }
    }
    let local_command_ui_active = props.is_local_command_ui_active;
    let search_dialog_active =
        show_quick_open.get() || show_global_search.get() || show_history_picker.get();
    // CC `:415`: the footer's running count and team selector read the tasks.
    let tasks = use_app_state(&mut hooks, |state| state.tasks.clone());
    // Maps to: CC `useAppState(s => s.mcp.resources)` and
    // `useAppState(s => s.agentDefinitions.activeAgents)` consumed by
    // `useTypeahead`/`generateUnifiedSuggestions`. Keep these selectors in
    // PromptInput so source updates wake the input without a second registry.
    let typeahead_mcp_resources = use_app_state(&mut hooks, |state| state.mcp.resources.clone());
    let typeahead_agents = use_app_state(&mut hooks, |state| {
        state.agent_definitions.active_agents.clone()
    });
    let team_context = use_app_state(&mut hooks, |state| state.team_context.clone());
    // CC `PromptInput.tsx:600` `useMemo(..., [teamContext])` (identity dep).
    let cached_teams = hooks.use_memo(
        {
            let team_context = team_context.clone();
            move || prompt_cached_teams(team_context.as_deref())
        },
        team_context
            .as_ref()
            .map(|context| std::sync::Arc::as_ptr(context) as usize),
    );
    // CC `:636` `teamsFooterVisible`.
    let teams_footer_visible = !cached_teams.is_empty();
    let team_member_count = if teams_footer_visible {
        prompt_team_member_count(team_context.as_deref())
    } else {
        0
    };
    let prompt_dialog_active = search_dialog_active
        || show_model_picker.get()
        || show_fast_mode_picker.get()
        || show_thinking_toggle.get()
        || props.show_bashes_dialog
        || show_teams_dialog.get()
        || show_bridge_dialog.get()
        || is_external_editor_active.get();
    (props.on_modal_overlay_change)(prompt_dialog_active);

    let vim_columns = prompt_text_input_columns(hooks.use_terminal_size().0);
    // CC's vim input is `BaseTextInput`'s `useInput`, active while the text
    // input has focus (`:2902`): not while a footer pill is selected. A
    // selection that went stale is cleared in this render body below. The
    // focus's history-search term is not here: the search state is
    // declared after this handler.
    let footer_pill_selected_at_render = raw_footer_selection.is_some();
    let app_store_for_vim = app_store.clone();
    hooks.use_propagated_terminal_events(move |event| {
        if !vim_enabled
            || local_command_ui_active
            || prompt_dialog_active
            || footer_pill_selected_at_render
        {
            return;
        }
        let TerminalEvent::Key(KeyEvent {
            code,
            kind,
            modifiers,
            ..
        }) = event.event()
        else {
            return;
        };
        if *kind == KeyEventKind::Release || modifiers.contains(KeyModifiers::CONTROL) {
            return;
        }
        // CC's vim input stops no key: while an agent is being selected or
        // viewed, the keys `useBackgroundTaskNavigation` acts on go on to it.
        let for_navigation = view_selection_mode
            != crate::state::app_state_store::ViewSelectionMode::None
            && (matches!(code, KeyCode::Esc)
                || (matches!(code, KeyCode::Up | KeyCode::Down)
                    && modifiers.contains(KeyModifiers::SHIFT))
                || (view_selection_mode.is_selecting()
                    && matches!(code, KeyCode::Char('f' | 'k'))));
        if vim_mode.get() == VimMode::Insert {
            if matches!(code, KeyCode::Esc) {
                vim_mode.set(VimMode::Normal);
                if !for_navigation {
                    event.stop_propagation();
                }
            }
            return;
        }
        let current = input.read().clone();
        // CC's normal-mode edits reach the input through `VimTextInput`'s
        // `onChange` (`useVimInput.ts:89`, `:120`).
        let before_edit = current.clone();
        let cursor_before_edit = cursor_offset.get();
        let pasted_before_edit = pasted_contents.read().clone();
        let app_store_for_edit = app_store_for_vim.as_ref();
        let cancel_if_edited = move || {
            let edited = input.read().clone();
            if edited != before_edit {
                cancel_on_change(app_store_for_edit, help_open);
                push_on_change(
                    input_buffer,
                    &before_edit,
                    cursor_before_edit,
                    &pasted_before_edit,
                    &edited,
                );
            }
        };
        let cursor =
            crate::utils::cursor::Cursor::from_text(current, vim_columns, cursor_offset.get());
        let pending_vim_command = *vim_pending_command.read();
        if let Some(pending) = pending_vim_command {
            vim_pending_command.set(None);
            match (pending, code) {
                (VimPendingCommand::Delete, KeyCode::Char('d')) => {
                    let (next, offset) = delete_vim_logical_line(cursor.text(), cursor.offset());
                    input.set(next);
                    cursor_offset.set(offset);
                }
                (VimPendingCommand::Delete, KeyCode::Char('w')) => {
                    let next = cursor.delete_word_after();
                    input.set(next.text().to_string());
                    cursor_offset.set(next.offset());
                }
                (VimPendingCommand::Delete, KeyCode::Char('$')) => {
                    let next = cursor.delete_to_line_end().cursor;
                    input.set(next.text().to_string());
                    cursor_offset.set(next.offset());
                }
                (VimPendingCommand::Replace, KeyCode::Char(ch)) => {
                    let next = cursor.del().insert(&ch.to_string()).left();
                    input.set(next.text().to_string());
                    cursor_offset.set(next.offset());
                }
                _ => {}
            }
            cancel_if_edited();
            event.stop_propagation();
            return;
        }
        let mut next_cursor = None;
        match code {
            KeyCode::Char('i') => vim_mode.set(VimMode::Insert),
            KeyCode::Char('a') => {
                cursor_offset.set(cursor.right().offset());
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('I') => {
                cursor_offset.set(cursor.start_of_line().offset());
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('A') => {
                cursor_offset.set(cursor.end_of_line().offset());
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('h') | KeyCode::Left => next_cursor = Some(cursor.left()),
            KeyCode::Char('l') | KeyCode::Right => next_cursor = Some(cursor.right()),
            KeyCode::Char('j') | KeyCode::Down => next_cursor = Some(cursor.down()),
            KeyCode::Char('k') | KeyCode::Up => next_cursor = Some(cursor.up()),
            KeyCode::Char('0') | KeyCode::Home => next_cursor = Some(cursor.start_of_line()),
            KeyCode::Char('$') | KeyCode::End => next_cursor = Some(cursor.end_of_line()),
            KeyCode::Char('w') => next_cursor = Some(cursor.next_word()),
            KeyCode::Char('b') => next_cursor = Some(cursor.prev_word()),
            KeyCode::Char('d') => vim_pending_command.set(Some(VimPendingCommand::Delete)),
            KeyCode::Char('r') => vim_pending_command.set(Some(VimPendingCommand::Replace)),
            KeyCode::Char('D') => {
                let next = cursor.delete_to_line_end().cursor;
                input.set(next.text().to_string());
                cursor_offset.set(next.offset());
            }
            KeyCode::Char('C') => {
                let next = cursor.delete_to_line_end().cursor;
                input.set(next.text().to_string());
                cursor_offset.set(next.offset());
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('o') => {
                let end = cursor.end_of_line().offset();
                let mut value = cursor.text().to_string();
                value.insert(end, '\n');
                input.set(value);
                cursor_offset.set(end + 1);
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('O') => {
                let start = cursor.start_of_line().offset();
                let mut value = cursor.text().to_string();
                value.insert(start, '\n');
                input.set(value);
                cursor_offset.set(start);
                vim_mode.set(VimMode::Insert);
            }
            KeyCode::Char('J') => {
                let end = cursor.end_of_line().offset();
                let mut value = cursor.text().to_string();
                if value[end..].starts_with('\n') {
                    value.replace_range(end..end + 1, " ");
                    input.set(value);
                    cursor_offset.set(end);
                }
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let next = cursor.del();
                input.set(next.text().to_string());
                cursor_offset.set(next.offset());
            }
            KeyCode::Esc => {}
            KeyCode::Enter => return,
            KeyCode::Char(_) => {}
            _ => return,
        }
        cancel_if_edited();
        if let Some(next) = next_cursor {
            cursor_offset.set(next.offset());
        }
        if !for_navigation {
            event.stop_propagation();
        }
    });

    // Keep typed text separated from an image chip. Cursor movement already
    // treats chips atomically; this mirrors CC's post-image spacing filter.
    let app_store_for_chip = app_store.clone();
    hooks.use_propagated_terminal_events(move |event| {
        if local_command_ui_active
            || prompt_dialog_active
            || (vim_enabled && vim_mode.get() == VimMode::Normal)
        {
            return;
        }
        let TerminalEvent::Key(KeyEvent {
            code: KeyCode::Char(ch),
            kind,
            modifiers,
            ..
        }) = event.event()
        else {
            return;
        };
        if *kind == KeyEventKind::Release
            || ch.is_whitespace()
            || modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::META)
        {
            return;
        }
        let value = input.read().clone();
        let offset = crate::utils::cursor::clamp_cursor(&value, cursor_offset.get());
        let before = &value[..offset];
        let Some(open) = before.rfind("[Image #") else {
            return;
        };
        if before[open..].ends_with(']')
            && before[open + "[Image #".len()..before.len() - 1]
                .chars()
                .all(|ch| ch.is_ascii_digit())
        {
            // The filtered character still reaches `onChange`
            // (`useTextInput.ts:435`).
            cancel_on_change(app_store_for_chip.as_ref(), help_open);
            let pasted = pasted_contents.read().clone();
            insert_search_dialog_text(input, cursor_offset, ch.to_string());
            push_on_change(input_buffer, &value, offset, &pasted, &input.read());
            event.stop_propagation();
        }
    });

    let has_editable_queued_command =
        crate::utils::message_queue_manager::get_command_queue_snapshot()
            .iter()
            .any(crate::utils::message_queue_manager::is_queued_command_editable);
    hooks.use_propagated_terminal_events(move |event| {
        if !has_editable_queued_command || local_command_ui_active || prompt_dialog_active {
            return;
        }
        let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event.event() else {
            return;
        };
        if *kind == KeyEventKind::Release || !matches!(code, KeyCode::Esc) {
            return;
        }
        let current_input = input.read().clone();
        if let Some(result) = crate::utils::message_queue_manager::pop_all_editable(
            &current_input,
            cursor_offset.get(),
        ) {
            input.set(result.text);
            cursor_offset.set(result.cursor_offset);
            input_mode.set(PromptInputMode::Prompt);
            if !result.images.is_empty() {
                let mut restored = pasted_contents.read().clone();
                for image in result.images {
                    restored.insert(image.id(), image);
                }
                pasted_contents.set(restored);
            }
            event.stop_propagation();
        }
    });

    // Exit shell mode from an empty input before TextInput handles the key.
    // This is official view-local mode behavior rather than a configurable
    // application action.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event.event() else {
            return;
        };
        if *kind == KeyEventKind::Release
            || local_command_ui_active
            || prompt_dialog_active
            || input_mode.get() != PromptInputMode::Bash
            || !input.read().is_empty()
        {
            return;
        }
        if matches!(code, KeyCode::Backspace | KeyCode::Delete | KeyCode::Esc) {
            input_mode.set(PromptInputMode::Prompt);
            // CC PromptInput.tsx:2459-2465 changes mode without returning:
            // the same Escape still reaches doublePressEscFromEmpty below.
            if !matches!(code, KeyCode::Esc) {
                event.stop_propagation();
            }
        }
    });

    // Maps to CC PromptInput's Chat/Global action registry. Unlike the prior
    // raw-key branch this honors user keybinding overrides and chord ownership.
    let keybinding_runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let prompt_actions_active = !local_command_ui_active && !prompt_dialog_active;
    // Maps to: CC `PromptInput.tsx:2199-2224`. The hooks are unconditional;
    // under QUICK_SEARCH (off in the production build) they are active and
    // their handlers open the dialogs. (`prompt_actions_active` stands in
    // for CC's `!isModalOverlayActive`, a known seam.)
    let quick_search = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::QuickSearch,
    );
    let quick_search_active = quick_search && prompt_actions_active;
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "app:quickOpen",
        ContextName::Global,
        move || quick_search_active,
        move || {
            if quick_search {
                show_quick_open.set(true);
                help_open.set(false);
            }
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "app:globalSearch",
        ContextName::Global,
        move || quick_search_active,
        move || {
            if quick_search {
                show_global_search.set(true);
                help_open.set(false);
            }
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "help:dismiss",
        ContextName::Help,
        move || help_open.get(),
        move || {
            help_open.set(false);
            true
        },
    );
    // Maps to: CC `PromptInput.tsx:2226-2238`. The picker owns ctrl+r only
    // under the HISTORY_PICKER build feature; without it the binding is
    // inactive and useHistorySearch's inline search takes the key.
    // (`prompt_actions_active` stands in for CC's `!isModalOverlayActive`,
    // a known seam.)
    let history_picker = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::HistoryPicker,
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "history:search",
        ContextName::Global,
        move || history_picker && prompt_actions_active,
        move || {
            show_history_picker.set(true);
            help_open.set(false);
            true
        },
    );
    // Maps to: CC `:529-567` — the CoordinatorTaskPanel selection: -1 is the
    // pill, 0 `main`, 1..N the agent rows (`AppStateStore.ts:100-103`).
    let coordinator_task_index = use_app_state(&mut hooks, |state| state.coordinator_task_index);
    let viewing_agent_task_id =
        use_app_state(&mut hooks, |state| state.viewing_agent_task_id.clone());
    // The names the panel shows count toward its rows in the height budget.
    let agent_name_registry =
        use_app_state(&mut hooks, |state| Arc::clone(&state.agent_name_registry));
    let coordinator_task_count =
        crate::components::coordinator_agent_status::coordinator_task_count(&tasks);
    // `:544-557`: the pill renders only for background tasks the panel does
    // not list; without it the -1 sentinel would select nothing, so the
    // minimum is the `main` row.
    let has_bg_task_pill = {
        let is_internal = crate::utils::build_profile::build_audience().is_internal();
        tasks.values().any(|task| {
            crate::tasks::types::is_background_task(task)
                && !(is_internal && crate::tasks::local_agent_task::is_panel_agent_task(task))
        })
    };
    let min_coordinator_index = if has_bg_task_pill { -1 } else { 0 };
    // `:558-567`: clamp the index when the list shrinks beneath it. CC's
    // effect, as a render-body write that settles (an unchanged value writes
    // nothing).
    if let Some(store) = app_store.as_ref() {
        if coordinator_task_index >= coordinator_task_count as i32 {
            set_coordinator_task_index(store, |_| {
                min_coordinator_index.max(coordinator_task_count as i32 - 1)
            });
        } else if coordinator_task_index < min_coordinator_index {
            set_coordinator_task_index(store, |_| min_coordinator_index);
        }
    }
    // Maps to: CC PromptInput.tsx:625-635 `tasksFooterVisible`: any running
    // task, of any kind, or (ant) a panel with rows — it lists retained
    // completed agents too — unless the teammate tree holds them all
    // (`shouldHideTasksFooter`). The count is already 0 off ant builds.
    let running_task_count = tasks
        .values()
        .filter(|task| task.status() == "running")
        .count();
    let tasks_footer_visible = (running_task_count > 0 || coordinator_task_count > 0)
        && !footer_tasks_state.hide_tasks_footer;
    // CC `:466`, `:477-485`: the running teammates in name order, and whether
    // the tasks pill is a team selector — teammates running, or one in view.
    let in_process_teammates =
        crate::tasks::in_process_teammate_task::get_running_teammates_sorted(&tasks)
            .into_iter()
            .map(|teammate| teammate.task_id.clone())
            .collect::<Vec<_>>();
    let viewed_teammate_permission_mode = app_store.as_ref().and_then(|store| {
        crate::state::selectors::get_viewed_teammate_task(&store.get())
            .map(|teammate| teammate.permission_mode)
    });
    let is_teammate_mode =
        !in_process_teammates.is_empty() || viewed_teammate_permission_mode.is_some();
    // CC `:486-495` `effectiveToolPermissionContext`: the footer shows the
    // viewed teammate's mode.
    let footer_permission_mode = viewed_teammate_permission_mode.unwrap_or(props.permission_mode);
    let footer_items = [
        tasks_footer_visible.then_some(FooterItem::Tasks),
        teams_footer_visible.then_some(FooterItem::Teams),
        bridge_footer_visible.then_some(FooterItem::Bridge),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    // Maps to: CC PromptInput effective `footerItemSelected` + clear effect —
    // null out AppState when the selected pill stopped rendering.
    let footer_item_selected = raw_footer_selection.filter(|item| footer_items.contains(item));
    if raw_footer_selection.is_some() && footer_item_selected.is_none() {
        if let Some(store) = app_store.as_ref() {
            // P3 §3a (F-A1): CC clears via `prev.footerSelection === null
            // ? prev : { ...prev, footerSelection: null }`
            // (PromptInput.tsx:671-673). Render-body write — an already-null
            // selection returns `prev` untouched (no frame scheduled).
            store.set_state(|prev| {
                if prev.footer_selection.is_none() {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                next.footer_selection = None;
                crate::state::store::UpdateDecision::Replace {
                    next: Arc::new(next),
                    result: (),
                }
            });
        }
    }
    // Maps to: CC PromptInput.tsx:678-682. No footer item here for
    // `tmuxSelected` (ant-only) or `bagelSelected` (`bagelFooterVisible` is
    // hardcoded false, :432-434).
    let tasks_selected = footer_item_selected == Some(FooterItem::Tasks);
    let teams_selected = footer_item_selected == Some(FooterItem::Teams);
    let bridge_selected = footer_item_selected == Some(FooterItem::Bridge);
    let select_footer_item = {
        let store = app_store.clone();
        move |item: Option<FooterItem>| {
            if let Some(store) = store.as_ref() {
                // P3 §3a (F-A1): CC selects via `prev.footerSelection === item
                // ? prev : { ...prev, footerSelection: item }`
                // (PromptInput.tsx:686); an unchanged selection returns
                // `prev` untouched.
                store.set_state(|prev| {
                    if prev.footer_selection == item {
                        return crate::state::store::UpdateDecision::Same(());
                    }
                    let mut next = (**prev).clone();
                    next.footer_selection = item;
                    crate::state::store::UpdateDecision::Replace {
                        next: Arc::new(next),
                        result: (),
                    }
                });
            }
            // CC `:688-691`: selecting the tasks pill starts the team
            // selector at the leader and the panel at its first row.
            if item == Some(FooterItem::Tasks) {
                let mut teammate_footer_index = teammate_footer_index;
                teammate_footer_index.set(0);
                if let Some(store) = store.as_ref() {
                    set_coordinator_task_index(store, |_| min_coordinator_index);
                }
            }
        }
    };
    // Maps to: CC `:696-710 navigateFooter(delta, exitAtStart)`: the pill
    // `delta` along from the one selected at this render; from the first,
    // upward leaves the footer when `exit_at_start`.
    let navigate_footer = {
        let items = footer_items.clone();
        let select = select_footer_item.clone();
        move |delta: isize, exit_at_start: bool| -> bool {
            let index = footer_item_selected
                .and_then(|selected| items.iter().position(|item| *item == selected))
                .map_or(-1, |index| index as isize);
            if let Some(item) = usize::try_from(index + delta)
                .ok()
                .and_then(|next| items.get(next))
            {
                select(Some(*item));
                return true;
            }
            if delta < 0 && exit_at_start {
                select(None);
                return true;
            }
            false
        }
    };
    // CC `:2255-2397`: the footer's keys, in one listener as CC's
    // `useKeybindings` is, so keys reaching it in one frame are taken in
    // order. The handlers read this render's selection, team index and
    // selection mode, as CC's closures do; the coordinator task list in
    // their first branches is ant-only. In teammate mode the tasks pill is a
    // team selector: left and right cycle the leader and the running
    // teammates; down without one opens the dialog.
    //
    // `isActive: !!footerItemSelected && !isModalOverlayActive`, where a
    // local command's UI counts as a modal overlay (`:365-366`).
    let footer_keys_active =
        footer_item_selected.is_some() && !prompt_dialog_active && !local_command_ui_active;
    let team_size = 1 + in_process_teammates.len();
    let teammate_footer_index_at_render = teammate_footer_index.get();
    let footer_handlers: crate::keybindings::use_keybinding::KeybindingHandlers = vec![
        (
            "footer:up".to_string(),
            Box::new({
                let navigate_footer = navigate_footer.clone();
                let store = app_store.clone();
                move || {
                    // CC `:2258-2268`: up moves within the coordinator task
                    // list before leaving the pill (the count is 0 off ant).
                    if tasks_selected
                        && coordinator_task_count > 0
                        && coordinator_task_index > min_coordinator_index
                    {
                        if let Some(store) = store.as_ref() {
                            set_coordinator_task_index(store, |prev| prev - 1);
                        }
                        return true;
                    }
                    navigate_footer(-1, true);
                    true
                }
            }),
        ),
        (
            "footer:down".to_string(),
            Box::new({
                let navigate_footer = navigate_footer.clone();
                let select = select_footer_item.clone();
                let set_show_bashes_dialog = props.set_show_bashes_dialog.clone();
                let store = app_store.clone();
                move || {
                    // CC `:2270-2283`: down moves within the list and never
                    // leaves the pill.
                    if tasks_selected && coordinator_task_count > 0 {
                        if coordinator_task_index < coordinator_task_count as i32 - 1 {
                            if let Some(store) = store.as_ref() {
                                set_coordinator_task_index(store, |prev| prev + 1);
                            }
                        }
                        return true;
                    }
                    if tasks_selected && !is_teammate_mode {
                        set_show_bashes_dialog(true);
                        select(None);
                        return true;
                    }
                    navigate_footer(1, false);
                    true
                }
            }),
        ),
        (
            "footer:next".to_string(),
            Box::new({
                let navigate_footer = navigate_footer.clone();
                let mut teammate_footer_index = teammate_footer_index;
                move || {
                    if tasks_selected && is_teammate_mode {
                        teammate_footer_index.set((teammate_footer_index.get() + 1) % team_size);
                        return true;
                    }
                    navigate_footer(1, false);
                    true
                }
            }),
        ),
        (
            "footer:previous".to_string(),
            Box::new({
                let navigate_footer = navigate_footer.clone();
                let mut teammate_footer_index = teammate_footer_index;
                move || {
                    if tasks_selected && is_teammate_mode {
                        teammate_footer_index
                            .set((teammate_footer_index.get() + team_size - 1) % team_size);
                        return true;
                    }
                    navigate_footer(-1, false);
                    true
                }
            }),
        ),
        (
            "footer:openSelected".to_string(),
            Box::new({
                let store = app_store.clone();
                let select = select_footer_item.clone();
                let set_show_bashes_dialog = props.set_show_bashes_dialog.clone();
                let in_process_teammates = in_process_teammates.clone();
                let tasks = Arc::clone(&tasks);
                move || {
                    // CC `:2307-2310`: while an agent is being selected the
                    // pill does not open; the key is still consumed, so the
                    // selection does not see it.
                    if view_selection_mode.is_selecting() {
                        return true;
                    }
                    match footer_item_selected {
                        // CC `:2318-2326`: the team selector switches the
                        // view to the agent picked; the selection stays.
                        Some(FooterItem::Tasks) if is_teammate_mode => {
                            if let Some(store) = store.as_ref() {
                                match teammate_footer_index_at_render {
                                    0 => crate::state::teammate_view_helpers::exit_teammate_view(
                                        store,
                                    ),
                                    index => {
                                        if let Some(task_id) = in_process_teammates.get(index - 1) {
                                            crate::state::teammate_view_helpers::enter_teammate_view(
                                                task_id, store,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        // CC `:2327-2338`: `main` returns to the leader, an
                        // agent row opens that agent's view, and anything
                        // else (no panel rows, the pill itself) opens the
                        // dialog.
                        Some(FooterItem::Tasks) => {
                            let selected_task_id = usize::try_from(coordinator_task_index - 1)
                                .ok()
                                .and_then(|index| {
                                    crate::components::coordinator_agent_status::get_visible_agent_tasks(
                                        &tasks,
                                    )
                                    .get(index)
                                    .map(|task| task.task_id.clone())
                                });
                            if coordinator_task_index == 0 && coordinator_task_count > 0 {
                                if let Some(store) = store.as_ref() {
                                    crate::state::teammate_view_helpers::exit_teammate_view(store);
                                }
                            } else if let (Some(store), Some(task_id)) =
                                (store.as_ref(), selected_task_id)
                            {
                                crate::state::teammate_view_helpers::enter_teammate_view(
                                    &task_id, store,
                                );
                            } else {
                                set_show_bashes_dialog(true);
                                select(None);
                            }
                        }
                        Some(FooterItem::Teams) => {
                            show_teams_dialog.set(true);
                            select(None);
                        }
                        Some(FooterItem::Bridge) => {
                            show_bridge_dialog.set(true);
                            select(None);
                        }
                        // CC `:2312-2317`, `:2340-2354`: the companion pill
                        // needs BUDDY, tmux is ant-only and bagel does
                        // nothing; the key is consumed all the same.
                        Some(FooterItem::Companion | FooterItem::Tmux | FooterItem::Bagel)
                        | None => {}
                    }
                    true
                }
            }),
        ),
        (
            "footer:clearSelection".to_string(),
            Box::new({
                let select = select_footer_item.clone();
                move || {
                    select(None);
                    true
                }
            }),
        ),
        (
            // CC `:2369-2391`. No default binding carries this action
            // (`defaultBindings.ts:233-244`), so it runs only when a user
            // binds it; the rows' `x to stop` hint names that key.
            "footer:close".to_string(),
            Box::new({
                let store = app_store.clone();
                let select = select_footer_item.clone();
                let tasks = Arc::clone(&tasks);
                let viewing_agent_task_id = viewing_agent_task_id.clone();
                let mut input = input;
                let mut cursor_offset = cursor_offset;
                move || {
                    if !tasks_selected || coordinator_task_index < 1 {
                        // Not handled — `x` falls through to type-to-exit.
                        return false;
                    }
                    let visible =
                        crate::components::coordinator_agent_status::get_visible_agent_tasks(
                            &tasks,
                        );
                    let Some(task) = visible.get(coordinator_task_index as usize - 1) else {
                        return false;
                    };
                    // The selected row IS the viewed agent: `x` types into
                    // the steering input instead, through CC's `onChange`,
                    // which deselects the footer (`:1194-1199`) and cancels
                    // as every `onChange` does, and pushes the input to the
                    // undo buffer; the autocomplete reset follows from the
                    // render-body input diff, as for the type-to-exit path.
                    if view_selection_mode
                        == crate::state::app_state_store::ViewSelectionMode::ViewingAgent
                        && viewing_agent_task_id.as_deref() == Some(task.task_id.as_str())
                    {
                        cancel_on_change(store.as_ref(), help_open);
                        select(None);
                        let before = input.read().clone();
                        let mut current = before.clone();
                        let offset =
                            crate::utils::cursor::clamp_cursor(&current, cursor_offset.get());
                        current.insert(offset, 'x');
                        push_on_change(
                            input_buffer,
                            &before,
                            offset,
                            &pasted_contents.read(),
                            &current,
                        );
                        input.set(current);
                        cursor_offset.set(offset + 1);
                        return true;
                    }
                    if let Some(store) = store.as_ref() {
                        crate::state::teammate_view_helpers::stop_or_dismiss_agent(
                            &task.task_id,
                            store,
                        );
                        if task.status != "running" {
                            set_coordinator_task_index(store, |index| {
                                min_coordinator_index.max(index - 1)
                            });
                        }
                    }
                    true
                }
            }),
        ),
    ];
    use_keybindings(
        &mut hooks,
        keybinding_runtime.clone(),
        footer_handlers,
        ContextName::Footer,
        move || footer_keys_active,
    );
    {
        let store = app_store.clone();
        let select = select_footer_item.clone();
        let mut input = input;
        let mut cursor_offset = cursor_offset;
        hooks.use_propagated_terminal_events(move |event| {
            if store
                .as_ref()
                .and_then(|s| s.get().footer_selection)
                .is_none()
                || prompt_dialog_active
            {
                return;
            }
            let TerminalEvent::Key(KeyEvent {
                code: KeyCode::Char(ch),
                kind,
                modifiers,
                ..
            }) = event.event()
            else {
                return;
            };
            if *kind == KeyEventKind::Release
                || modifiers.intersects(
                    KeyModifiers::CONTROL
                        | KeyModifiers::ALT
                        | KeyModifiers::META
                        | KeyModifiers::SUPER,
                )
            {
                return;
            }
            // CC `:2451`: type-to-exit goes through `onChange`.
            cancel_on_change(store.as_ref(), help_open);
            select(None);
            let before = input.read().clone();
            let mut current = before.clone();
            let offset = crate::utils::cursor::clamp_cursor(&current, cursor_offset.get());
            current.insert(offset, *ch);
            push_on_change(
                input_buffer,
                &before,
                offset,
                &pasted_contents.read(),
                &current,
            );
            input.set(current);
            cursor_offset.set(offset + ch.len_utf8());
            event.stop_propagation();
        });
    }
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:modelPicker",
        ContextName::Chat,
        move || prompt_actions_active,
        {
            let mut show_model_picker = show_model_picker;
            move || {
                show_model_picker.set(!show_model_picker.get());
                show_fast_mode_picker.set(false);
                show_thinking_toggle.set(false);
                help_open.set(false);
                true
            }
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:fastMode",
        ContextName::Chat,
        move || prompt_actions_active && crate::utils::fast_mode::is_fast_mode_enabled(),
        move || {
            show_fast_mode_picker.set(!show_fast_mode_picker.get());
            show_model_picker.set(false);
            show_thinking_toggle.set(false);
            help_open.set(false);
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:thinkingToggle",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            show_thinking_toggle.set(!show_thinking_toggle.get());
            show_model_picker.set(false);
            show_fast_mode_picker.set(false);
            help_open.set(false);
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:cycleMode",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            should_cycle_permission_mode.set(true);
            help_open.set(false);
            true
        },
    );
    let deferred_stash_sender = deferred_action_channel.0.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:stash",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            let _ = deferred_stash_sender.try_send(PromptDeferredAction::Stash);
            true
        },
    );
    let image_paste_sender = image_paste_channel.0.clone();
    let clipboard_image_override = props.clipboard_image_override.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:imagePaste",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            let sender = image_paste_sender.clone();
            let override_image = clipboard_image_override.clone();
            std::thread::spawn(move || {
                let image =
                    override_image.or_else(crate::utils::image_paste::get_image_from_clipboard);
                let _ = sender.send_blocking(image);
            });
            true
        },
    );
    let editor_sender = editor_channel.0.clone();
    let external_editor_available = editor_runtime.is_some()
        && crate::utils::prompt_editor::external_editor_command().is_some();
    let deferred_editor_sender = deferred_action_channel.0.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:externalEditor",
        ContextName::Chat,
        move || prompt_actions_active && external_editor_available,
        move || {
            let _ = deferred_editor_sender.try_send(PromptDeferredAction::ExternalEditor);
            true
        },
    );
    let deferred_newline_sender = deferred_action_channel.0.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:newline",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            let _ = deferred_newline_sender.try_send(PromptDeferredAction::Newline);
            true
        },
    );
    let deferred_undo_sender = deferred_action_channel.0.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:undo",
        ContextName::Chat,
        move || prompt_actions_active,
        move || {
            let _ = deferred_undo_sender.try_send(PromptDeferredAction::Undo);
            true
        },
    );
    // CC PromptInput.tsx:2142-2146: history is handled by TextInput after cursor movement.
    let mut arrow_history = use_arrow_key_history(&mut hooks);
    let mut history_search = use_history_search(
        &mut hooks,
        UseHistorySearchOptions {
            input,
            cursor_offset,
            focus: !local_command_ui_active && !prompt_dialog_active,
        },
    );
    let history_search_active = history_search.is_active();
    let queued_commands = crate::hooks::use_command_queue::use_command_queue(&mut hooks);
    // Maps to: CC `exampleCommands.ts:143` `getCurrentProjectConfig()` — a
    // cached read; globalConfig is not part of CC AppState.
    let example_files = crate::utils::config::get_current_project_config().example_files;
    let example_command = hooks.use_const(move || {
        crate::utils::example_commands::example_command_from_cache(
            example_files.as_deref(),
            crate::utils::example_commands::runtime_example_entropy(),
        )
    });

    // Maps to: CC `:713-721` — the prompt suggestion the forked agent in the
    // query loop generated.
    let prompt_suggestion_hook = crate::hooks::use_prompt_suggestion::use_prompt_suggestion(
        &mut hooks,
        crate::hooks::use_prompt_suggestion::UsePromptSuggestionProps {
            input_value: &input.read(),
            is_assistant_responding: props.is_loading,
        },
    );

    let typeahead_input = input.read().clone();
    // Maps to: CC PromptInput.tsx:1508 — suppress the canonical suggestions,
    // so history navigation never competes with an invisible autocomplete.
    let typeahead = use_typeahead(
        &mut hooks,
        &typeahead_input,
        cursor_offset.get(),
        Arc::clone(&commands),
        Arc::new(typeahead_mcp_resources),
        Arc::new(typeahead_agents),
        input_mode.get() == PromptInputMode::Bash,
        history_search_active || arrow_history.history_index.get() > 0,
    );
    // CC `useTypeahead.tsx:472-476`, inside the hook PromptInput runs.
    let thinking_toggle_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:thinkingToggle",
        ContextName::Chat,
        "alt+t",
    );
    let has_suggestions = !history_search_active
        && typeahead.has_suggestions
        && (input_mode.get() == PromptInputMode::Prompt
            || matches!(
                typeahead.kind,
                SuggestionKind::Shell | SuggestionKind::Agent | SuggestionKind::SlackChannel
            ))
        && autocomplete_dismissed_input.read().as_deref() != Some(input.read().as_str());
    let typeahead_count = typeahead.suggestions.len() as i32;
    let mut typeahead_selected = typeahead.selected;
    let typeahead_selection_reset = typeahead.selection_reset;
    let typeahead_suggestions = Arc::clone(&typeahead.suggestions);
    let typeahead_kind = typeahead.kind;
    let typeahead_file_token = typeahead.file_token.clone();
    let max_column_width = typeahead.max_column_width;
    let typeahead_argument_hint = typeahead.command_argument_hint.clone();
    let typeahead_inline_ghost_text = typeahead.inline_ghost_text.clone();
    let typeahead_dismiss = typeahead.dismiss.clone();
    let empty_suggestions = hooks.use_const(Arc::<Vec<_>>::default);

    // Reset autocomplete selection when the actual input text changes. This is
    // the `onChange → selectedSuggestion=0` behavior from CC PromptInput.
    //
    // Typed changes already ran this in the text input's change event (the
    // `on_change` handler below, CC's `onChange`), so on a typing frame
    // `prev_input == input` and nothing here writes. This render-body diff
    // is the fallback for the programmatic edits (undo, stash, suggestion
    // accept, controlled updates, …) that set `input` without going through
    // the text input — CC's `trackAndSetInput`, which is not `onChange`.
    if prev_input.read().as_str() != input.read().as_str() {
        on_input_text_replaced(
            &input.read(),
            prev_input,
            typeahead_selection_reset,
            autocomplete_dismissed_input,
        );
    }

    // `useTypeahead` is the sole suggestion-state owner. Reuse its memoized
    // result for keybindings, terminal events, deferred submit, and rendering
    // instead of independently rebuilding the fuzzy result in each branch.
    let suggestions_for_accept = Arc::clone(&typeahead_suggestions);
    let file_token_for_accept = typeahead_file_token.clone();
    let inline_ghost_text_for_accept = typeahead_inline_ghost_text.clone();
    let commands_for_accept = Arc::clone(&commands);
    let mut autocomplete_dismissed_input_for_accept = autocomplete_dismissed_input;
    // Maps to: CC useTypeahead `useRegisterKeybindingContext('Autocomplete', …)` —
    // so Chat's history:previous/next resolvers last-win to autocomplete:*.
    use_register_keybinding_context(
        &mut hooks,
        keybinding_runtime.clone(),
        ContextName::Autocomplete,
        prompt_actions_active && has_suggestions,
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "autocomplete:accept",
        ContextName::Autocomplete,
        move || prompt_actions_active && has_suggestions,
        move || {
            let current_input = input.read().clone();
            let scope = crate::hooks::use_typeahead::TypeaheadHandlerScope {
                input: &current_input,
                cursor_offset: cursor_offset.get(),
                is_bash_mode: input_mode.get() == PromptInputMode::Bash,
                suggestions: suggestions_for_accept.as_slice(),
                selected_suggestion: typeahead_selected.get(),
                suggestion_type: typeahead_kind,
                file_token: file_token_for_accept.as_ref(),
                commands: commands_for_accept.as_slice(),
                effective_ghost_text: inline_ghost_text_for_accept
                    .as_ref()
                    .filter(|ghost| ghost.insert_position == cursor_offset.get()),
            };
            if let Some(action) = crate::hooks::use_typeahead::handle_autocomplete_accept(&scope) {
                match action {
                    crate::hooks::use_typeahead::SuggestionAcceptance::Replace {
                        input: value,
                        cursor_offset: offset,
                        dismiss,
                        submit_action,
                    } => {
                        cursor_offset.set(offset);
                        input.set(value.clone());
                        if dismiss {
                            autocomplete_dismissed_input_for_accept.set(Some(value));
                        }
                        debug_assert!(!submit_action);
                    }
                    crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions => {
                        autocomplete_dismissed_input_for_accept.set(Some(current_input.clone()));
                    }
                    crate::hooks::use_typeahead::SuggestionAcceptance::SubmitSuggestion
                    | crate::hooks::use_typeahead::SuggestionAcceptance::SubmitAction => {
                        debug_assert!(false, "handleTab never submits");
                    }
                }
                typeahead_selected.set(0);
            }
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "autocomplete:previous",
        ContextName::Autocomplete,
        move || prompt_actions_active && has_suggestions,
        move || {
            let selected = typeahead_selected.get();
            typeahead_selected.set(crate::hooks::use_typeahead::handle_autocomplete_previous(
                selected,
                typeahead_count,
            ));
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "autocomplete:next",
        ContextName::Autocomplete,
        move || prompt_actions_active && has_suggestions,
        move || {
            let selected = typeahead_selected.get();
            typeahead_selected.set(crate::hooks::use_typeahead::handle_autocomplete_next(
                selected,
                typeahead_count,
            ));
            true
        },
    );
    use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "autocomplete:dismiss",
        ContextName::Autocomplete,
        move || prompt_actions_active && has_suggestions,
        move || {
            // Maps to CC `handleAutocompleteDismiss`: cancel the debounced
            // producers, `clearSuggestions()`, then remember the input so the
            // synchronous producers stay quiet until it changes.
            typeahead_dismiss.handle_autocomplete_dismiss();
            autocomplete_dismissed_input.set(Some(input.read().clone()));
            true
        },
    );
    let deferred_submit_sender = deferred_action_channel.0.clone();
    let keybinding_runtime_for_submit = keybinding_runtime.clone();
    let store_for_submit = app_store.clone();
    use_keybinding(
        &mut hooks,
        keybinding_runtime_for_submit,
        "chat:submit",
        ContextName::Chat,
        // Registered while an agent is being selected too: the text input
        // then leaves Enter alone instead of submitting it itself. Not while
        // a footer pill is selected: this Enter is the text input's, whose
        // focus that takes away (`:2902`).
        move || {
            prompt_actions_active
                && footer_item_selected.is_none()
                && (!has_suggestions
                    || typeahead_kind == SuggestionKind::Command
                    || view_selection_mode.is_selecting())
        },
        move || {
            // CC `:1336-1342`: while an agent is being selected, Enter
            // confirms the selection (`useBackgroundTaskNavigation`) and
            // submits nothing. Read at the key: the submit lands later, after
            // the selection has already opened a transcript. A suggestion
            // that is not a command's keeps its own Enter.
            if store_for_submit
                .as_ref()
                .is_some_and(|store| store.get().view_selection_mode.is_selecting())
                || (has_suggestions && typeahead_kind != SuggestionKind::Command)
            {
                return false;
            }
            let action = if has_suggestions {
                PromptDeferredAction::SubmitSuggestion
            } else {
                PromptDeferredAction::Submit
            };
            let _ = deferred_submit_sender.try_send(action);
            true
        },
    );

    let pruned_pasted_contents =
        input_paste::prune_unreferenced_images(&input.read(), &pasted_contents.read());
    if pruned_pasted_contents != *pasted_contents.read() {
        pasted_contents.set(pruned_pasted_contents);
    }

    // The cursor this render shows, which the change handler below reads as
    // the edit's starting point.
    edit_cursor_offset.set(cursor_offset.get());

    // Autocomplete/help owns these keys before useTextInput sees them. Hooks are
    // polled in registration order, so stopping propagation here mirrors CC's
    // child autocomplete handlers blocking BaseTextInput.
    let suggestions_for_events = Arc::clone(&typeahead_suggestions);
    let file_token_for_events = typeahead_file_token.clone();
    let typeahead_kind_for_events = typeahead_kind;
    let inline_ghost_text_for_events = typeahead_inline_ghost_text.clone();
    let commands_for_events = Arc::clone(&commands);
    let mut autocomplete_dismissed_input_for_events = autocomplete_dismissed_input;
    let prompt_suggestion_for_keys = prompt_suggestion_state.clone();
    let prompt_suggestion_hook_for_keys = prompt_suggestion_hook.clone();
    let app_store_for_suggestion_keys = app_store.clone();
    let mut input_mode_for_suggestion_keys = input_mode;
    let mut notifications_for_typeahead = notifications.clone();
    let keybinding_runtime_for_events = keybinding_runtime.clone();
    hooks.use_propagated_terminal_events({
        move |event| match event.event() {
            TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) if *kind != KeyEventKind::Release => {
                if local_command_ui_active || history_search_active || prompt_dialog_active {
                    return;
                }

                if help_open.get()
                    && matches!(code, KeyCode::Enter | KeyCode::Backspace | KeyCode::Delete)
                {
                    help_open.set(false);
                    event.stop_propagation();
                    return;
                }

                if modifiers.is_empty()
                    && matches!(code, KeyCode::Char('?'))
                    && input.read().is_empty()
                {
                    help_open.set(!help_open.get());
                    event.stop_propagation();
                    return;
                }

                let prompt_suggestion_can_accept = input.read().is_empty()
                    && prompt_suggestion_for_keys.shown_at > 0
                    && prompt_suggestion_for_keys.text.is_some()
                    && !prompt_suggestion_viewing_agent;
                // Maps to CC useTypeahead `handleKeyDown` (bridged through
                // `useInput` in the source) followed by the `autocomplete:*`
                // keybinding fallbacks for hosts without a keybinding runtime.
                let current_input = input.read().clone();
                let visible_suggestions: &[prompt_input_footer_suggestions::SuggestionItem] =
                    if has_suggestions {
                        suggestions_for_events.as_slice()
                    } else {
                        &[]
                    };
                let scope = crate::hooks::use_typeahead::TypeaheadHandlerScope {
                    input: &current_input,
                    cursor_offset: cursor_offset.get(),
                    is_bash_mode: input_mode.get() == PromptInputMode::Bash,
                    suggestions: visible_suggestions,
                    selected_suggestion: typeahead_selected.get(),
                    suggestion_type: typeahead_kind_for_events,
                    file_token: file_token_for_events.as_ref(),
                    commands: commands_for_events.as_slice(),
                    effective_ghost_text: inline_ghost_text_for_events
                        .as_ref()
                        .filter(|ghost| ghost.insert_position == cursor_offset.get()),
                };
                let has_pending_chord = keybinding_runtime_for_events
                    .as_ref()
                    .is_some_and(|runtime| runtime.chord_pending());
                match crate::hooks::use_typeahead::handle_key_down(
                    *code,
                    *modifiers,
                    &scope,
                    prompt_suggestion_can_accept,
                    &thinking_toggle_shortcut,
                    has_pending_chord,
                ) {
                    Some(crate::hooks::use_typeahead::KeyDownEffect::AcceptPromptSuggestion) => {
                        let suggestion =
                            prompt_suggestion_for_keys.text.clone().unwrap_or_default();
                        // `useTypeahead` calls the `markAccepted` PromptInput
                        // hands it (`PromptInput.tsx:1509`).
                        prompt_suggestion_hook_for_keys.mark_accepted();
                        // acceptSuggestionText(suggestionText)
                        let (mode, value) =
                            crate::hooks::use_typeahead::accept_suggestion_text(&suggestion);
                        input_mode_for_suggestion_keys.set(mode);
                        cursor_offset.set(value.len());
                        input.set(value);
                        event.stop_propagation();
                        return;
                    }
                    Some(crate::hooks::use_typeahead::KeyDownEffect::AddNotification(
                        notification,
                    )) => {
                        notifications_for_typeahead.add_notification(notification);
                        event.stop_propagation();
                        return;
                    }
                    Some(crate::hooks::use_typeahead::KeyDownEffect::SetSelectedSuggestion(
                        selected,
                    )) => {
                        typeahead_selected.set(selected);
                        event.stop_propagation();
                        return;
                    }
                    Some(crate::hooks::use_typeahead::KeyDownEffect::HandleEnter(action)) => {
                        // CC `:1336-1342`: the submit an accepted suggestion
                        // makes is skipped while an agent is being selected,
                        // and the key goes on to confirm the selection (CC's
                        // Enter only calls `preventDefault`,
                        // `useTypeahead.tsx:1854-1857`).
                        let selecting = app_store_for_suggestion_keys
                            .as_ref()
                            .is_some_and(|store| store.get().view_selection_mode.is_selecting());
                        match action {
                            Some(crate::hooks::use_typeahead::SuggestionAcceptance::Replace {
                                input: value,
                                cursor_offset: offset,
                                dismiss,
                                submit_action,
                            }) => {
                                cursor_offset.set(offset);
                                input.set(value.clone());
                                if dismiss {
                                    autocomplete_dismissed_input_for_events.set(Some(value));
                                }
                                if submit_action && !selecting {
                                    should_submit_action.set(true);
                                }
                                typeahead_selected.set(0);
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::SubmitSuggestion,
                            ) => {
                                if !selecting {
                                    should_submit_suggestion.set(true);
                                }
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::SubmitAction,
                            ) => {
                                if !selecting {
                                    should_submit_action.set(true);
                                }
                                typeahead_selected.set(0);
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions,
                            ) => {
                                autocomplete_dismissed_input_for_events
                                    .set(Some(current_input.clone()));
                                typeahead_selected.set(0);
                            }
                            None => {}
                        }
                        if !selecting {
                            event.stop_propagation();
                        }
                        return;
                    }
                    None => {}
                }

                match code {
                    // `autocomplete:accept` fallback: Tab while suggestions or
                    // ghost text are active.
                    KeyCode::Tab
                        if !modifiers.contains(KeyModifiers::SHIFT)
                            && (!visible_suggestions.is_empty()
                                || scope.effective_ghost_text.is_some()) =>
                    {
                        match crate::hooks::use_typeahead::handle_autocomplete_accept(&scope) {
                            Some(crate::hooks::use_typeahead::SuggestionAcceptance::Replace {
                                input: value,
                                cursor_offset: offset,
                                dismiss,
                                submit_action,
                            }) => {
                                cursor_offset.set(offset);
                                input.set(value.clone());
                                if dismiss {
                                    autocomplete_dismissed_input_for_events.set(Some(value));
                                }
                                debug_assert!(!submit_action);
                                typeahead_selected.set(0);
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions,
                            ) => {
                                autocomplete_dismissed_input_for_events
                                    .set(Some(current_input.clone()));
                                typeahead_selected.set(0);
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::SubmitSuggestion
                                | crate::hooks::use_typeahead::SuggestionAcceptance::SubmitAction,
                            ) => {
                                debug_assert!(false, "handleTab never submits");
                            }
                            None => {}
                        }
                        event.stop_propagation();
                    }
                    // `autocomplete:previous` / `autocomplete:next` fallbacks,
                    // bound to the bare arrows as the matcher compares
                    // modifiers exactly (Shift+arrows select agents).
                    KeyCode::Up if has_suggestions && modifiers.is_empty() => {
                        let sel = typeahead_selected.get();
                        typeahead_selected.set(
                            crate::hooks::use_typeahead::handle_autocomplete_previous(
                                sel,
                                typeahead_count,
                            ),
                        );
                        event.stop_propagation();
                    }
                    KeyCode::Down if has_suggestions && modifiers.is_empty() => {
                        let sel = typeahead_selected.get();
                        typeahead_selected.set(
                            crate::hooks::use_typeahead::handle_autocomplete_next(
                                sel,
                                typeahead_count,
                            ),
                        );
                        event.stop_propagation();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });

    let (columns, terminal_rows) = hooks.use_terminal_size();
    let text_input_columns = prompt_text_input_columns(columns);
    // Official main-screen/native-scrollback PromptInput does not cap the
    // input viewport. The 50% bottom-slot cap is fullscreen-only upstream.
    let max_visible_lines = None;

    let text_input_focused = !history_search_active
        && !local_command_ui_active
        && !prompt_dialog_active
        && footer_item_selected.is_none();
    // CC `:2903-2904` `showCursor`: no caret while a footer pill is selected
    // or history is searched. Its `cursorAtImageChip` term (`:851-853`) is
    // not taken: CC then draws the whole chip from its highlight, cursor
    // cell included, while `BaseTextInput` here lays no highlight on the
    // cursor cell — the chip's first cell is inverted by the caret instead.
    let text_input_show_cursor = footer_item_selected.is_none() && !history_search_active;
    // CC PromptInput.tsx:1663,2510-2511 owns a separate double-press timer
    // from useTextInput's clear-input timer. Decide eligibility from this
    // render's input, not the final text after an entire input batch edits it.
    let double_press_esc_from_empty = use_double_press(&mut hooks);
    let mut pending_show_message_selector = hooks.use_state(|| 0usize);
    let rewind_escape_active = text_input_focused
        // CC's useInput closure keeps these branches active for the entire
        // render batch, even after its first Escape closes help or pops queue.
        && !help_open.get()
        && !has_editable_queued_command
        && !props.messages.is_empty()
        && input.read().is_empty()
        && !props.is_loading;
    hooks.use_propagated_terminal_events(move |event| {
        if rewind_escape_active
            && matches!(event.event(), TerminalEvent::Key(KeyEvent {
                code: KeyCode::Esc, kind, ..
            }) if *kind != KeyEventKind::Release)
        {
            double_press_esc_from_empty.press();
            if double_press_esc_from_empty.take_triggered() {
                // HandlerMut is invoked during render; preserve each source
                // callback instead of collapsing two pairs in one input batch.
                pending_show_message_selector.set(pending_show_message_selector.get() + 1);
            }
            // TextInput must receive this Escape too: its independent timer
            // still owns clearing. Earlier help/footer/queue/dialog handlers
            // already consume the keys that belong to their own actions.
        }
    });
    let pending_shows = pending_show_message_selector.get();
    if pending_shows > 0 {
        pending_show_message_selector.set(0);
        for _ in 0..pending_shows {
            (props.on_show_message_selector)(());
        }
    }
    let mut text_input = use_text_input(
        &mut hooks,
        UseTextInputOptions {
            // Maps to: CC PromptInput.tsx:1148-1160 `onChange` — the work that
            // follows a keystroke, plus `trackAndSetInput → onInputChange`
            // (:382-388), runs in the input event. Doing it here instead of by
            // diffing during render is what keeps a typing frame to one
            // update pass: every `State` written during render forces the
            // settle pass to re-run the update (and this component is most
            // of it). The render-body emission near the end stays as the
            // fallback for programmatic edits; the parent ignores repeats.
            on_change: Handler::from({
                let app_store = app_store.clone();
                let on_input_change = props.on_input_change.clone();
                let on_input_state_change = props.on_input_state_change.clone();
                move |text: String| {
                    if prev_input.read().as_str() == text.as_str() {
                        return;
                    }
                    // CC `:1174-1193`: the undo push, from the input and
                    // cursor before this change; the cursor is then this
                    // change's, for a next change before the next render.
                    let before = prev_input.read().clone();
                    push_on_change(
                        input_buffer,
                        &before,
                        edit_cursor_offset.get(),
                        &pasted_contents.read(),
                        &text,
                    );
                    let mut edit_cursor = edit_cursor_offset;
                    edit_cursor.set(cursor_offset.get());
                    on_input_text_changed(
                        app_store.as_ref(),
                        &text,
                        prev_input,
                        typeahead_selection_reset,
                        autocomplete_dismissed_input,
                        help_open,
                    );
                    on_input_change(text.clone());
                    on_input_state_change(PromptInputTextUpdate {
                        revision: last_controlled_revision.get().unwrap_or_default(),
                        text,
                        mode: Some(input_mode.get()),
                        pasted_contents: Some(pasted_contents.read().clone()),
                        cursor_offset: Some(cursor_offset.get()),
                    });
                }
            }),
            on_clear_input: Handler::default(),
            on_history_reset: Handler::from({
                let arrow_history = arrow_history.clone();
                move |_| {
                    let mut history = arrow_history.clone();
                    history.reset();
                }
            }),
            // CC's text input never consumes Escape; while an agent is being
            // selected or viewed, the REPL's `useBackgroundTaskNavigation`
            // acts on it after this input has.
            escape_event_passthrough: view_selection_mode
                != crate::state::app_state_store::ViewSelectionMode::None,
            select_navigation_passthrough: false,
            preceding_keybinding_contexts: Vec::new(),
            value: input,
            cursor_offset,
            inline_ghost_text: typeahead_inline_ghost_text.clone(),
            focus: text_input_focused,
            multiline: true,
            columns: text_input_columns,
            max_visible_lines,
            // CC PromptInput passes no mask to its text input.
            mask: String::new(),
            disable_cursor_movement_for_up_down_keys: has_suggestions,
            disable_escape_double_press: has_suggestions,
            // While a query is running, Escape belongs to the Repl-level
            // chat:cancel handler (CC CancelRequestHandler isActive gate);
            // the input yields Escape. Ctrl+C stays with the input's clear and
            // double-press exit even then: Cometix binds it to app:exit, 2.0.x
            // semantics (default_bindings.rs).
            cancel_passthrough: props.is_loading,
        },
    );

    // Deferred actions observe the input state after TextInput has processed
    // the same terminal-event batch. This avoids action handlers racing ahead
    // of character edits on iocraft's independent event subscriptions.
    // CC `:1716-1725` `handleUndo`: only when `canUndo`.
    if should_undo.get() {
        should_undo.set(false);
        if input_buffer.can_undo() {
            if let Some(previous_state) = input_buffer.undo() {
                input.set(previous_state.text);
                cursor_offset.set(previous_state.cursor_offset);
                pasted_contents.set(previous_state.pasted_contents);
            }
        }
    }
    if should_stash.get() {
        should_stash.set(false);
        if input.read().trim().is_empty() {
            let stash = stashed_prompt.read().clone();
            if let Some(stash) = stash {
                input.set(stash.text);
                cursor_offset.set(stash.cursor_offset);
                pasted_contents.set(stash.pasted_contents);
                stashed_prompt.set(None);
            }
        } else {
            stashed_prompt.set(Some(PromptStash {
                text: input.read().clone(),
                cursor_offset: cursor_offset.get(),
                mode: input_mode.get(),
                pasted_contents: pasted_contents.read().clone(),
            }));
            input.set(String::new());
            cursor_offset.set(0);
            pasted_contents.set(std::collections::BTreeMap::new());
        }
    }
    if should_open_external_editor.get() {
        should_open_external_editor.set(false);
        is_external_editor_active.set(true);
        if editor_sender.try_send(input.read().clone()).is_err() {
            is_external_editor_active.set(false);
        }
    }
    if should_insert_newline.get() {
        should_insert_newline.set(false);
        // CC `:1728-1733` `handleNewline`: push, then insert.
        input_buffer.push_to_buffer(
            input.read().clone(),
            cursor_offset.get(),
            pasted_contents.read().clone(),
        );
        let mut current = input.read().clone();
        let offset = crate::utils::cursor::clamp_cursor(&current, cursor_offset.get());
        current.insert(offset, '\n');
        input.set(current);
        cursor_offset.set(offset + 1);
    }

    // Deferred submit/cycle actions — props handlers live outside terminal
    // event closure lifetimes. Each submit path only collects the input it
    // calls CC's `onSubmit` with; the one body below runs for each.
    // (`isSubmittingSlashCommand`, the second argument, feeds only the
    // dropdown check the body does not port.)
    let mut submit_requests: Vec<String> = Vec::new();
    if should_submit_suggestion.get() {
        should_submit_suggestion.set(false);
        let selected_suggestion = typeahead_suggestions
            .get(typeahead_selected.get() as usize)
            .cloned();
        let command_application = selected_suggestion.as_ref().and_then(|item| {
            crate::utils::suggestions::command_suggestions::apply_command_suggestion(
                item,
                true,
                commands.as_slice(),
            )
        });
        let text = command_application
            .as_ref()
            .map(|application| application.input.clone())
            .or_else(|| {
                selected_suggestion
                    .as_ref()
                    .map(|item| item.command_text.clone())
            })
            .unwrap_or_else(|| input.to_string());
        let requires_arguments = command_application
            .as_ref()
            .is_some_and(|application| !application.should_submit)
            || (command_application.is_none()
                && selected_suggestion
                    .as_ref()
                    .is_some_and(|suggestion| {
                        crate::utils::suggestions::command_suggestions::command_suggestion_requires_arguments(
                            suggestion,
                            commands.as_slice(),
                        )
                    }));
        if requires_arguments {
            let text = format!("{} ", text.trim_end());
            cursor_offset.set(text.len());
            input.set(text.clone());
            autocomplete_dismissed_input.set(Some(text));
            typeahead_selected.set(0);
        } else {
            // `applyCommandSuggestion` (`commandSuggestions.ts:536`):
            // `onSubmit(newInput, true)`.
            submit_requests.push(text);
        }
    }

    if should_submit_action.get() {
        should_submit_action.set(false);
        // CC `:2136`: `chat:submit` calls `onSubmit(input)`. A custom-title
        // suggestion's Enter also lands here (CC `useTypeahead.tsx:1548`).
        submit_requests.push(input.read().clone());
    }

    if should_cycle_permission_mode.get() {
        should_cycle_permission_mode.set(false);
        if !cycle_viewed_teammate_permission_mode(app_store.as_ref()) {
            (props.on_permission_mode_cycle)(());
        }
    }

    if let Some(text) = history_search.take_pending_submit() {
        // CC `:498-501`: a history search match is submitted through
        // `onSubmit(entry.display)`. History search keeps the Enter, so the
        // store is as it was at the key.
        submit_requests.push(text);
    }

    if let Some(text) = text_input.take_pending_submit() {
        // The text input's own Enter (`onSubmit={onSubmit}`).
        submit_requests.push(text);
    }

    // Maps to: CC `:1319-1490` `onSubmit`, the one body every submit path
    // calls.
    for input_param in submit_requests {
        // `:1321`.
        let mut input_param = input_param.js_trim_end().to_string();
        // `:1323-1341`, read fresh from the store: nothing is submitted while
        // a footer pill that is still shown is selected — Ctrl+R is a Global
        // binding, so a search can start from one — or while an agent is
        // being selected, where Enter confirms the selection.
        if app_store.as_ref().is_some_and(|store| {
            let state = store.get();
            state
                .footer_selection
                .is_some_and(|item| footer_items.contains(&item))
                || state.view_selection_mode.is_selecting()
        }) {
            continue;
        }
        // `:1344-1346`.
        let has_images = pasted_contents
            .read()
            .values()
            .any(|content| matches!(content, input_paste::PastedContent::Image { .. }));
        // `:1348-1387`: an empty input, or the suggestion itself, takes the
        // suggestion — not with images attached, and only in the leader's
        // view.
        let suggestion_text = prompt_suggestion_state.text.clone().truthy();
        let viewing_agent = app_store.as_ref().is_some_and(|store| {
            store
                .get()
                .viewing_agent_task_id
                .as_deref()
                .truthy()
                .is_some()
        });
        let input_matches_suggestion = input_param.js_trim().is_empty()
            || suggestion_text.as_deref() == Some(input_param.as_str());
        let mut speculation_accept = None;
        if let Some(suggestion_text) = suggestion_text
            && input_matches_suggestion
            && !has_images
            && !viewing_agent
        {
            let active_speculation = app_store.as_ref().and_then(|store| {
                let state = store.get();
                match &state.speculation {
                    crate::state::app_state_store::SpeculationState::Active(active) => {
                        Some(SpeculationAccept {
                            state: active.clone(),
                            speculation_session_time_saved_ms: state
                                .speculation_session_time_saved_ms,
                        })
                    }
                    crate::state::app_state_store::SpeculationState::Idle => None,
                }
            });
            if let Some(accept) = active_speculation {
                // `:1362-1381`: the suggestion is accepted and its
                // speculation injected; `skipReset`, as the reset would abort
                // the speculation first.
                prompt_suggestion_hook.mark_accepted();
                prompt_suggestion_hook.log_outcome_at_submission(&suggestion_text, true);
                input_param = suggestion_text;
                speculation_accept = Some(accept);
            } else if prompt_suggestion_state.shown_at > 0 {
                // `:1383-1387`.
                prompt_suggestion_hook.mark_accepted();
                input_param = suggestion_text;
            }
        }
        if speculation_accept.is_none() {
            // `:1390-1418` (`@name` direct messages under agent swarms):
            // `utils/directMemberMessage.ts` is not ported.

            // `:1422-1425`.
            if input_param.js_trim().is_empty() && !has_images {
                continue;
            }
            // `:1427-1442` (no early return while the suggestions dropdown
            // shows) keeps the text input's Enter from submitting beside
            // `useTypeahead`'s own Enter on the dropdown, which submits the
            // command itself with `isSubmittingSlashCommand`. The port routes
            // Enter once, at the key: `chat:submit` takes the typeahead's
            // submit while command suggestions show and stays inactive while
            // others do (see its binding above). Checking the dropdown here
            // again, a render after the key, would drop a submit the key
            // already routed.

            // `:1445-1447`.
            if prompt_suggestion_state.text.as_deref().truthy().is_some()
                && prompt_suggestion_state.shown_at > 0
            {
                prompt_suggestion_hook.log_outcome_at_submission(&input_param, false);
            }
            // `:1450` `removeNotification('stash-hint')`: the stash hint
            // notification is not ported.

            // `:1452-1462`: route the input to the agent in view.
            if let Some(task) = active_agent_task(app_store.as_ref()) {
                hand_input_to_agent(input, cursor_offset, input_buffer);
                typeahead_selected.set(0);
                (props.on_agent_submit)(AgentSubmission {
                    input: input_param,
                    task,
                });
                continue;
            }
        }
        // `:1464-1469` (and `:1367-1380` for an accepted speculation): the
        // leader's submission. An accepted speculation's text is the
        // suggestion as it is, whatever the input mode, and its history entry
        // carries no pasted contents (`REPL.tsx:4477-4482`).
        let (text, submitted_pasted_contents) = if speculation_accept.is_some() {
            (input_param, BTreeMap::new())
        } else {
            (
                input_modes::prepend_mode_character_to_input(&input_param, input_mode.get()),
                pasted_contents.read().clone(),
            )
        };
        prompt_history::add_to_history_with_pasted(&text, &submitted_pasted_contents);
        arrow_history.reset();
        restore_stash_or_clear(
            input,
            cursor_offset,
            pasted_contents,
            stashed_prompt,
            input_mode,
        );
        typeahead_selected.set(0);
        submit_count += 1;
        (props.on_submit)(PromptSubmission {
            text,
            pasted_contents: submitted_pasted_contents,
            from_keybinding: false,
            speculation_accept,
        });
    }

    if let Some(direction) = text_input.take_pending_history() {
        // CC PromptInput.tsx:582-596,1256,1278: logical-line gates remain
        // separate from TextInput's wrapped/logical cursor movement.
        let current = input.read().clone();
        let on_boundary_line = match direction {
            HistoryDirection::Up => current.find('\n').is_none_or(|i| cursor_offset.get() <= i),
            HistoryDirection::Down => current.rfind('\n').is_none_or(|i| cursor_offset.get() > i),
        };
        // Maps to: CC handleHistoryUp/Down — when multiple slash suggestions
        // are visible, ↑/↓ belong to autocomplete (not history). Draining the
        // pending event avoids TextInput's history path resetting selection.
        if typeahead_count > 1 || !on_boundary_line {
            let _ = direction;
        } else {
            let current_input = input.read().clone();
            let cursor_before_history = cursor_offset.get();
            let pasted_before_history = pasted_contents.read().clone();
            let popped_queue = direction == HistoryDirection::Up
                && crate::utils::message_queue_manager::pop_all_editable(
                    &current_input,
                    cursor_offset.get(),
                )
                .is_some_and(|result| {
                    input.set(result.text);
                    cursor_offset.set(result.cursor_offset);
                    input_mode.set(PromptInputMode::Prompt);
                    if !result.images.is_empty() {
                        let mut restored = pasted_contents.read().clone();
                        for image in result.images {
                            restored.insert(image.id(), image);
                        }
                        pasted_contents.set(restored);
                    }
                    true
                });
            if popped_queue {
                typeahead_selected.set(0);
            } else {
                if input_mode.get() == PromptInputMode::Bash {
                    let with_mode = input_modes::prepend_mode_character_to_input(
                        &input.read(),
                        input_mode.get(),
                    );
                    input.set(with_mode);
                    cursor_offset.set(cursor_offset.get().saturating_add(1));
                }
                let history_index_before = arrow_history.history_index.get();
                let reached_footer =
                    arrow_history.navigate(direction, input, cursor_offset, pasted_contents);
                if reached_footer && direction == HistoryDirection::Down && !footer_items.is_empty()
                {
                    let selected = match direction {
                        crate::hooks::use_text_input::HistoryDirection::Up => {
                            footer_items.last().copied()
                        }
                        crate::hooks::use_text_input::HistoryDirection::Down => {
                            footer_items.first().copied()
                        }
                    };
                    select_footer_item(selected);
                    // CC `:1286-1290`: entering the tasks pill marks its hint
                    // seen.
                    if selected == Some(FooterItem::Tasks)
                        && crate::utils::config::load_global_config().has_seen_tasks_hint
                            != Some(true)
                    {
                        let _ = crate::utils::config::save_global_config(|config| {
                            if config.has_seen_tasks_hint != Some(true) {
                                config.has_seen_tasks_hint = Some(true);
                            }
                        });
                    }
                }
                let selected = input.read().clone();
                let history_mode = input_modes::get_mode_from_input(&selected);
                let value = input_modes::get_value_from_input(&selected);
                input_mode.set(match history_mode {
                    input_modes::HistoryMode::Prompt => PromptInputMode::Prompt,
                    input_modes::HistoryMode::Bash => PromptInputMode::Bash,
                });
                // CC `:1225-1231`: a history entry is set through `onChange`
                // — only when navigation moved (`useArrowKeyHistory.tsx:130`),
                // with the mode character already taken off (`:140-143`).
                // The queue pop above is `trackAndSetInput` (`:1675`).
                let navigated = arrow_history.history_index.get() != history_index_before;
                if navigated {
                    push_on_change(
                        input_buffer,
                        &current_input,
                        cursor_before_history,
                        &pasted_before_history,
                        &value,
                    );
                }
                cursor_offset.set(cursor_offset.get().min(value.len()));
                input.set(value);
                typeahead_selected.set(0);
                if navigated {
                    cancel_on_change(app_store.as_ref(), help_open);
                }
            }
        }
    }

    // Maps to: CC's controlled `input`/`onInputChange` pair. Emit after all
    // deferred edits/submits so the parent snapshot reflects this frame's
    // final value. The parent ignores unchanged values.
    (props.on_input_change)(input.read().clone());
    (props.on_input_state_change)(PromptInputTextUpdate {
        revision: last_controlled_revision.get().unwrap_or_default(),
        text: input.read().clone(),
        mode: Some(input_mode.get()),
        pasted_contents: Some(pasted_contents.read().clone()),
        cursor_offset: Some(cursor_offset.get()),
    });

    if text_input.exit.take_should_exit() {
        (props.on_exit)(());
    }

    // CC's dialog early returns unmount the TextInput child and its Escape
    // timer. Our inline hook remains retained: clear only that child timer
    // when replacing the input tree (L1 lifetime adaptation). Footer focus
    // and history search do not unmount it; PromptInput's rewind timer lives
    // above these branches and must survive. The external-editor placeholder
    // also replaces TextInput (CC PromptInput.tsx:2948-2965).
    let input_child_unmounted = show_quick_open.get()
        || show_global_search.get()
        || show_history_picker.get()
        || props.show_bashes_dialog
        || show_teams_dialog.get()
        || show_bridge_dialog.get()
        || show_fast_mode_picker.get()
        || show_model_picker.get()
        || show_thinking_toggle.get()
        || is_external_editor_active.get();
    if input_child_unmounted && text_input.escape.is_pending() {
        text_input.escape.clear();
    }

    // iocraft needs one hook sequence on every render, so the input's hooks
    // sit above the dialog returns below. CC's own last hook
    // (`PromptInput.tsx:2774`) and its render-body suggestion writes
    // (`:1515-1544`) also come before its dialog returns (`:2778-2966`), so
    // those run with a dialog open too. Some of the hooks here belong to
    // children CC does not render while a dialog shows (the Footer and
    // `Notifications.tsx:80-166`): their subscriptions and memos are side
    // effect free, and the one effect among them is held off while
    // `input_child_unmounted`, like an unmounted child, then runs once more
    // when the dialog closes, like a remount.
    let theme = hooks.use_context::<Theme>();
    let exit_hint = text_input.exit_hint().map(|s| s.to_string());
    let input_is_empty = input.read().is_empty();
    // Maps to: CC `:449-458` `briefOwnsGap`: in the brief-only view the brief
    // spinner and idle status own the gap above the input, so the prompt
    // drops its top margin. The read sits inside the build-feature ternary
    // (constant for the process, so the hook order is stable).
    let brief_owns_gap = if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    ) {
        use_app_state(&mut hooks, |state| {
            use crate::utils::process_env::JsTruthy;
            state.is_brief_only && state.viewing_agent_task_id.as_deref().truthy().is_none()
        })
    } else {
        false
    };
    // Maps to: CC PromptInput `viewingAgentTaskId` → agent name/color lookup.
    let (effective_viewing_agent_name, viewing_agent_color_name) =
        use_app_state(&mut hooks, |state| {
            let id = state.viewing_agent_task_id.as_deref()?;
            state
                .tasks
                .get(id)
                .and_then(|task| {
                    crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                })
                .map(|task| {
                    (
                        task.identity.agent_name.clone(),
                        task.identity.color.clone(),
                    )
                })
        })
        .map_or((None, None), |(name, color)| (Some(name), color));
    // Maps to: CC `useSwarmBanner.ts:108-122` — a viewed local agent
    // (`getActiveAgentForInput` → `named_agent`): the first registered name
    // whose id is the task's, its description, and its agent type, whose
    // color `getAgentColor` looks up at render.
    let viewed_named_agent = use_app_state(&mut hooks, |state| {
        let crate::state::selectors::ActiveAgentForInput::NamedAgent { task } =
            crate::state::selectors::get_active_agent_for_input(state)
        else {
            return None;
        };
        let name = state
            .agent_name_registry
            .iter()
            .find(|(_, agent_id)| agent_id.0 == task.task_id)
            .map(|(name, _)| name.clone());
        Some((name, task.description.clone(), task.agent_type.clone()))
    });
    let input_for_placeholder = input.read().clone();
    let prompt_placeholder = use_prompt_input_placeholder::prompt_input_placeholder(
        use_prompt_input_placeholder::PromptPlaceholderInput {
            input: &input_for_placeholder,
            submit_count: submit_count.get(),
            viewing_agent_name: effective_viewing_agent_name.as_deref(),
            queued_commands: &queued_commands,
            queued_command_up_hint_count: crate::utils::config::load_global_config()
                .queued_command_up_hint_count
                .unwrap_or(0),
            prompt_suggestion_enabled: use_app_state(&mut hooks, |state| {
                state.prompt_suggestion_enabled
            }),
            // PROACTIVE/KAIROS are not present in the external build.
            proactive_active: false,
            example_command: Some(example_command.as_str()),
        },
    );
    // CC `showPromptSuggestion` (`:1515-1519`) and the placeholder
    // (`:2599-2602`) gate on `!viewingAgentTaskId`, any viewed task, not only
    // a teammate with a name.
    let show_prompt_suggestion = show_prompt_suggestion(
        prompt_suggestion_hook.suggestion.as_deref(),
        input_mode.get() == PromptInputMode::Prompt,
        has_suggestions,
        prompt_suggestion_viewing_agent,
    );
    if show_prompt_suggestion {
        // CC `:1520-1522`.
        prompt_suggestion_hook.mark_shown();
    }
    // CC `:1524-1543`: a suggestion the input or a response hides before it
    // is ever shown is dropped (`logSuggestionSuppressed('timing')` is
    // telemetry).
    if prompt_suggestion_state.text.as_deref().truthy().is_some()
        && prompt_suggestion_hook.suggestion.is_none()
        && prompt_suggestion_state.shown_at == 0
        && !prompt_suggestion_viewing_agent
    {
        if let Some(store) = app_store.as_ref() {
            // P3 §3a: render-body write — once the suggestion is already
            // reset, this must return `prev` untouched or each notify pass
            // schedules another frame after the B3 flip (unbounded render
            // loop).
            store.set_state(|prev| {
                if prev.prompt_suggestion
                    == crate::state::app_state_store::PromptSuggestionState::default()
                {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                next.prompt_suggestion =
                    crate::state::app_state_store::PromptSuggestionState::default();
                crate::state::store::UpdateDecision::Replace {
                    next: Arc::new(next),
                    result: (),
                }
            });
        }
    }
    let placeholder = if input_mode.get() == PromptInputMode::Bash {
        Some("Enter shell command…".to_string())
    } else if show_prompt_suggestion {
        prompt_suggestion_hook.suggestion.clone()
    } else {
        prompt_placeholder
    };

    let render_suggestions = if !has_suggestions {
        Arc::clone(&empty_suggestions)
    } else {
        Arc::clone(&typeahead_suggestions)
    };
    let render_has_suggestions = !render_suggestions.is_empty();
    let notifications_context = notifications.clone();
    // Subscribed read (see the twin in prompt_input_footer.rs): the writer
    // returned by `use_notifications` has no subscription of its own.
    let has_notification = use_app_state(&mut hooks, |state| state.notifications.current.is_some());
    // Live bridge gates for the height budget — CC PromptInputFooter.tsx:241
    // feature('BRIDGE_MODE') + :255 isBridgeEnabled(); not AppState. The
    // entitlement closure is only evaluated past the cheap AppState gate
    // (auth-IO short-circuit documented at the callee).
    let bridge_feature_enabled = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::BridgeMode,
    );
    let status_indicator_count = use_app_state(&mut hooks, move |state| {
        prompt_input_footer::bridge_status_indicator_count_from_app(
            state,
            bridge_feature_enabled,
            crate::bridge::bridge_enabled::is_bridge_enabled,
        )
    });
    // Height computers read the scoped wake epoch: memory/sandbox/apiKeyHelper
    // visibility flips bump it, waking PromptInput to recompute height from
    // the live sources (both height sites read the same carrier — see
    // prompt_input_footer.rs Footer).
    let _footer_layout_epoch = footer_layout_wake.epoch();
    // Maps to: CC Notifications.tsx:80-83 tokenUsage useMemo ([messages]
    // identity dep); PromptInput's height budget needs the same value.
    let token_usage = hooks.use_memo(
        {
            let messages = std::sync::Arc::clone(&props.messages);
            move || notifications::token_usage_from_messages(&messages)
        },
        std::sync::Arc::as_ptr(&props.messages) as usize,
    );
    // Captured by value for the same reason as the Footer's twin computation:
    // the subscription hook retains the selector, so it may not borrow props.
    let notification_row_count = {
        let debug = props.debug;
        let api_key_status = props.api_key_status;
        let auto_updater_result = props.auto_updater_result.clone();
        let auto_updating = is_auto_updating.get();
        let ide_selection = props.ide_selection.clone();
        use_app_state(&mut hooks, move |state| {
            notifications::direct_footer_row_count_from_app(
                state,
                has_notification,
                debug,
                api_key_status,
                token_usage,
                auto_updater_result.as_ref(),
                auto_updating,
                ide_selection.as_ref(),
            )
        })
    };
    // Maps to: CC PromptInputFooter.tsx:136 `statusLineShouldDisplay(settings)`,
    // re-derived from live AppState per render (no startup snapshot). The
    // text itself is the Footer's read (CC StatusLine.tsx:195).
    let status_line_configured = use_app_state(&mut hooks, |state| {
        crate::components::status_line::status_line_should_display(&state.settings)
    });
    let rendered_lines = text_input.rendered_lines.clone();
    let base_input_state = BaseInputState::from(&text_input);
    // Maps to: PromptInput.tsx imageRefPositions + inside-chip snap useEffect.
    let displayed_value = input.read().clone();
    let image_ref_positions = image_ref_positions(&displayed_value);
    let cursor_for_image_snap = cursor_offset.get();
    let mut cursor_offset_for_image_snap = cursor_offset;
    let displayed_value_for_snap = displayed_value.clone();
    let image_ref_positions_for_snap = image_ref_positions.clone();
    hooks.use_effect(
        move || {
            let snapped = snap_cursor_inside_image_ref(
                &displayed_value_for_snap,
                cursor_for_image_snap,
                &image_ref_positions_for_snap,
            );
            if snapped != cursor_for_image_snap {
                cursor_offset_for_image_snap.set(snapped);
            }
        },
        (displayed_value.clone(), cursor_for_image_snap),
    );
    // Maps to: CC PromptInput.tsx:768-776#slashCommandTriggers. Command
    // validity is independent of mode, fuzzy suggestions and dropdown state.
    let slash_command_triggers = hooks.use_memo(
        {
            let value = displayed_value.clone();
            let commands = Arc::clone(&commands);
            move || {
                crate::utils::suggestions::command_suggestions::find_slash_command_positions(&value)
                    .into_iter()
                    .filter(|pos| {
                        crate::commands::has_command(&value[pos.start + 1..pos.end], &commands)
                    })
                    .collect::<Vec<_>>()
            }
        },
        (displayed_value.clone(), Arc::as_ptr(&commands) as usize),
    );
    let input_highlights = combined_highlights(
        &displayed_value,
        cursor_offset.get(),
        &slash_command_triggers,
    );
    // Maps to: CC `PromptInput.tsx:1033-1045`, keyed on the trigger count.
    let think_trigger_count =
        crate::utils::thinking::find_thinking_trigger_positions(&displayed_value).len();
    let mut notifications_for_ultrathink = notifications_context.clone();
    hooks.use_effect(
        move || {
            if think_trigger_count > 0 && crate::utils::thinking::is_ultrathink_enabled() {
                notifications_for_ultrathink.add_notification(
                    crate::context::notifications::Notification::text(
                        "ultrathink-active",
                        "Effort set to high for this turn",
                        crate::context::notifications::NotificationPriority::Immediate,
                    )
                    .with_timeout_ms(5000),
                );
            } else {
                notifications_for_ultrathink.remove_notification("ultrathink-active");
            }
        },
        think_trigger_count,
    );
    // Maps to: CC `:750-755`, `:1060-1069`.
    let ultrareview_trigger_count =
        if crate::commands::review::ultrareview_enabled::is_ultrareview_enabled() {
            crate::utils::ultraplan::keyword::find_ultrareview_trigger_positions(&displayed_value)
                .len()
        } else {
            0
        };
    let mut notifications_for_ultrareview = notifications_context.clone();
    hooks.use_effect(
        move || {
            if crate::commands::review::ultrareview_enabled::is_ultrareview_enabled()
                && ultrareview_trigger_count > 0
            {
                notifications_for_ultrareview.add_notification(
                    crate::context::notifications::Notification::text(
                        "ultrareview-active",
                        "Run /ultrareview after Claude finishes to review these changes in the cloud",
                        crate::context::notifications::NotificationPriority::Immediate,
                    )
                    .with_timeout_ms(5000),
                );
            }
        },
        ultrareview_trigger_count,
    );
    let history_query = history_search.query;
    let history_failed_match = history_search.failed_match.get();
    let input_row_height = rendered_lines.len().max(1);
    let terminal_focus = hooks.use_terminal_focus();
    // CC `Notifications.tsx:131` `getExternalEditor()` (`utils/editor.ts:166-171`):
    // $VISUAL wins over $EDITOR, each only when non-blank after trim. Residual:
    // the platform fallbacks (`:175-182`: notepad, code/vi/nano) are not
    // consulted for this hint yet.
    let editor_for_external_hint = crate::utils::process_env::var("VISUAL")
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            crate::utils::process_env::var("EDITOR").filter(|value| !value.trim().is_empty())
        });
    let external_editor_hint = external_editor_hint_notification_from_state(
        input_row_height > 1,
        false,
        external_editor_api_key_status(props.api_key_status),
        editor_for_external_hint.as_deref(),
    );
    let external_editor_hint_text = external_editor_hint
        .as_ref()
        .map(|notification| notification.text.clone())
        .unwrap_or_default();
    let should_reset_external_editor_hint = input_row_height <= 1;
    let mut notifications_context_for_hint = notifications_context;
    let mut external_editor_hint_signature_for_effect = external_editor_hint_signature;
    hooks.use_effect(
        move || {
            if input_child_unmounted {
                return;
            }
            if let Some(notification) = external_editor_hint {
                if external_editor_hint_signature_for_effect.read().as_deref()
                    != Some(notification.text.as_str())
                {
                    {
                        let context = &mut notifications_context_for_hint;
                        let signature = notification.text.clone();
                        context.add_notification(notification);
                        external_editor_hint_signature_for_effect.set(Some(signature));
                    }
                }
            } else if should_reset_external_editor_hint
                && external_editor_hint_signature_for_effect.read().is_some()
            {
                external_editor_hint_signature_for_effect.set(None);
            }
        },
        (
            should_reset_external_editor_hint,
            external_editor_hint_text,
            input_child_unmounted,
        ),
    );

    // CC `:2778-2808`: the background tasks and teams dialogs come before the
    // search dialogs.
    if props.show_bashes_dialog {
        let set_show_bashes_dialog = props.set_show_bashes_dialog.clone();
        let app_store_for_tasks = hooks
            .try_use_context::<crate::state::store::AppStore>()
            .map(|store| store.clone());
        return element! {
            BackgroundTasksDialog(
                app_store: app_store_for_tasks,
                on_done: move |_| set_show_bashes_dialog(false),
            )
        }
        .into_any();
    }

    // CC `:2795-2804`.
    if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() && show_teams_dialog.get() {
        let mut show_for_done = show_teams_dialog;
        return element! {
            TeamsDialog(
                initial_teams: cached_teams.clone(),
                on_done: move |_| show_for_done.set(false),
            )
        }
        .into_any();
    }

    // Maps to: CC `PromptInput.tsx:2806-2827`, under QUICK_SEARCH.
    if quick_search && show_quick_open.get() {
        let mut show_quick_open_for_done = show_quick_open;
        let input_for_insert = input;
        let cursor_for_insert = cursor_offset;
        let pasted_for_insert = pasted_contents;
        return element! {
            QuickOpenDialog(
                on_done: move |_| show_quick_open_for_done.set(false),
                on_insert: move |text: String| insert_search_dialog_text_at_cursor(
                    input_for_insert,
                    cursor_for_insert,
                    pasted_for_insert,
                    input_buffer,
                    text,
                ),
                results: Vec::<String>::new(),
                previews: Vec::new(),
            )
        }
        .into_any();
    }

    if quick_search && show_global_search.get() {
        let mut show_global_search_for_done = show_global_search;
        let input_for_insert = input;
        let cursor_for_insert = cursor_offset;
        let pasted_for_insert = pasted_contents;
        return element! {
            GlobalSearchDialog(
                on_done: move |_| show_global_search_for_done.set(false),
                on_insert: move |text: String| insert_search_dialog_text_at_cursor(
                    input_for_insert,
                    cursor_for_insert,
                    pasted_for_insert,
                    input_buffer,
                    text,
                ),
                matches: Vec::new(),
                previews: Vec::new(),
            )
        }
        .into_any();
    }

    if show_history_picker.get() {
        let mut show_history_picker_for_cancel = show_history_picker;
        let mut show_history_picker_for_select = show_history_picker;
        let mut input_for_select = input;
        let mut cursor_for_select = cursor_offset;
        let initial_query = input.read().clone();
        return element! {
            HistorySearchDialog(
                initial_query: Some(initial_query),
                entries: Some(
                    prompt_history::get_history()
                        .into_iter()
                        .map(|entry| crate::components::history_search_dialog::TimestampedHistoryEntry::new(entry.display, entry.timestamp_ms).with_pasted_contents(entry.pasted_contents))
                        .collect(),
                ),
                on_select: move |entry: crate::utils::prompt_history::HistoryEntry| {
                    let history_mode = input_modes::get_mode_from_input(&entry.display);
                    let text = input_modes::get_value_from_input(&entry.display);
                    input_mode.set(match history_mode {
                        input_modes::HistoryMode::Prompt => PromptInputMode::Prompt,
                        input_modes::HistoryMode::Bash => PromptInputMode::Bash,
                    });
                    cursor_for_select.set(text.len());
                    input_for_select.set(text);
                    pasted_contents.set(entry.pasted_contents);
                    show_history_picker_for_select.set(false);
                },
                on_cancel: move |_| show_history_picker_for_cancel.set(false),
            )
        }
        .into_any();
    }

    if show_bridge_dialog.get() {
        let mut show_for_done = show_bridge_dialog;
        let select_for_done = select_footer_item.clone();
        return element! {
            BridgeDialog(
                // CC `PromptInput.tsx:2862-2866`: `setShowBridgeDialog(false);
                // selectFooterItem(null)`.
                on_done: move |_| {
                    show_for_done.set(false);
                    select_for_done(None);
                },
            )
        }
        .into_any();
    }

    if is_external_editor_active.get() {
        return element! {
            View(
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                justify_content: JustifyContent::CENTER,
                border_style: BorderStyle::Round,
                border_color: prompt_border_color(input_mode.get(), &theme),
                border_left: false,
                border_right: false,
                width: 100pct,
            ) {
                Text(content: "Save and close editor to continue...".to_string(), dim: true, italic: true)
            }
        }
        .into_any();
    }

    if show_fast_mode_picker.get() {
        let mut show_for_done = show_fast_mode_picker;
        let mut notifications_for_done = notifications.clone();
        return element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                FastModePicker(
                    unavailable_reason: crate::utils::fast_mode::get_fast_mode_unavailable_reason(),
                    // Maps to: CC `PromptInput.tsx:2684-2697`
                    // `handleFastModeSelect`. The picker applied the choice;
                    // any result, the cancels' included, becomes the toggle
                    // notification. It is a `jsx: <Text>{result}</Text>`
                    // notification, drawn without the text kind's dimColor
                    // (`Notifications.tsx:286-289`): the plain text color.
                    on_done: move |done: crate::types::command::LocalCommandUiDone| {
                        show_for_done.set(false);
                        if let Some(result) = done.result.filter(|result| !result.is_empty()) {
                            notifications_for_done.add_notification(
                                crate::context::notifications::Notification::text(
                                    "fast-mode-toggled",
                                    result,
                                    crate::context::notifications::NotificationPriority::Immediate,
                                )
                                .with_color(crate::context::notifications::NotificationColor::Text)
                                .with_timeout_ms(3000),
                            );
                        }
                    },
                )
            }
        }
        .into_any();
    }

    if show_model_picker.get() {
        let mut notifications_for_model = notifications.clone();
        let store_for_model = app_store.clone();
        // CC :462-464.
        let is_fast_mode = fast_mode_feature_enabled && fast_mode_on;
        let main_loop_model_for_session = initial_app_state
            .as_ref()
            .and_then(|state| state.main_loop_model_for_session.clone());
        // Maps to: CC `PromptInput.tsx:2610-2649` `handleModelSelect`.
        let handle_model_select =
            move |(model, _effort): (Option<String>, Option<ModelEffortLevel>)| {
                let mut was_fast_mode_disabled = false;
                if let Some(store) = store_for_model.as_ref() {
                    was_fast_mode_disabled = store.replace_with(|prev| {
                        let disabled = crate::utils::fast_mode::is_fast_mode_enabled()
                            && !crate::utils::fast_mode::is_fast_mode_supported_by_model(
                                model.as_deref(),
                            )
                            && prev.fast_mode;
                        prev.main_loop_model = model.clone();
                        prev.main_loop_model_for_session = None;
                        // Turn off fast mode if switching to a model that
                        // doesn't support it.
                        if disabled {
                            prev.fast_mode = false;
                        }
                        disabled
                    });
                }
                let mut show_model_picker = show_model_picker;
                show_model_picker.set(false);
                let effective_fast_mode = is_fast_mode && !was_fast_mode_disabled;
                let mut message = format!(
                    "Model set to {}",
                    crate::utils::model::model::model_display_string(model.as_deref())
                );
                if crate::utils::extra_usage::is_billed_as_extra_usage(
                    model.as_deref(),
                    effective_fast_mode,
                    crate::utils::model::model::is_opus_1m_merge_enabled(),
                ) {
                    message.push_str(" · Billed as extra usage");
                }
                if was_fast_mode_disabled {
                    message.push_str(" · Fast mode OFF");
                }
                notifications_for_model.add_notification(
                    crate::context::notifications::Notification::text(
                        "model-switched",
                        message,
                        crate::context::notifications::NotificationPriority::Immediate,
                    )
                    .with_timeout_ms(3000),
                );
                crate::services::analytics::log_event(
                    "tengu_model_picker_hotkey",
                    serde_json::json!({"model": model}),
                );
            };
        // Maps to: CC `PromptInput.tsx:2651-2653` `handleModelCancel`.
        let handle_model_cancel = move |()| {
            let mut show_model_picker = show_model_picker;
            show_model_picker.set(false);
        };
        // Maps to: CC `PromptInput.tsx:2657-2675`.
        return element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                ModelPicker(
                    initial: initial_model.clone(),
                    session_model: main_loop_model_for_session,
                    on_select: handle_model_select,
                    on_cancel: handle_model_cancel,
                    is_standalone_command: true,
                    show_fast_mode_notice: is_fast_mode
                        && crate::utils::fast_mode::is_fast_mode_supported_by_model(
                            initial_model.as_deref(),
                        )
                        && crate::utils::fast_mode::is_fast_mode_available(),
                )
            }
        }
        .into_any();
    }

    // CC :2740-2758, returned in place of the input (:2856-2858). The toggle
    // owns its keys; this only handles the result.
    if show_thinking_toggle.get() {
        let current = app_store
            .as_ref()
            .and_then(|store| store.get().thinking_enabled)
            .unwrap_or(true);
        let select_store = app_store.clone();
        let mut select_notifications = notifications.clone();
        return element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                ThinkingToggle(
                    current_value: current,
                    is_mid_conversation: props.has_assistant_messages,
                    // CC :2713-2733 `handleThinkingSelect`.
                    on_select: move |enabled: bool| {
                        if let Some(store) = select_store.as_ref() {
                            store.replace_with(|state| state.thinking_enabled = Some(enabled));
                        }
                        show_thinking_toggle.set(false);
                        crate::services::analytics::log_event(
                            "tengu_thinking_toggled_hotkey",
                            serde_json::json!({ "enabled": enabled }),
                        );
                        // `<Text color={enabled ? 'suggestion' : undefined}
                        // dimColor={!enabled}>`: no colour renders inactive.
                        let notification = crate::context::notifications::Notification::text(
                            "thinking-toggled-hotkey",
                            format!("Thinking {}", if enabled { "on" } else { "off" }),
                            crate::context::notifications::NotificationPriority::Immediate,
                        )
                        .with_timeout_ms(3000);
                        select_notifications.add_notification(if enabled {
                            notification.with_color(
                                crate::context::notifications::NotificationColor::Suggestion,
                            )
                        } else {
                            notification
                        });
                    },
                    // CC :2735-2737 `handleThinkingCancel`.
                    on_cancel: move |_| show_thinking_toggle.set(false),
                )
            }
        }
        .into_any();
    }

    let show_vim_insert_footer =
        vim_enabled && vim_mode.get() == VimMode::Insert && !history_search_active;
    let footer_height = if render_has_suggestions {
        // Must be the same count SuggestionList renders (CC :199-201); a
        // reserved height that disagrees with the rows drawn leaves ghost rows.
        render_suggestions
            .len()
            .min(prompt_input_footer_suggestions::max_visible_items(
                terminal_rows,
                false,
            ))
    } else if help_open.get() {
        prompt_input_help_menu_height(usize::from(columns))
    } else {
        let suppress_hint = !input_is_empty || status_line_configured || history_search_active;
        // The pill predicate MUST be the same one the Footer component uses
        // to render its body row (footer_has_items, fed by the exact prop
        // expressions at the Footer mount below) — the old local `.max(1)`
        // band-aid diverged (no bash mode, its own vim condition) and, with a
        // status line occupying the budget's first row, left the tasks-pill
        // row unbudgeted: the prompt input row collapsed.
        prompt_input_footer::footer_height_for(
            status_line_configured,
            exit_hint.is_some(),
            history_search_active,
            suppress_hint,
            props.is_loading,
            footer_permission_mode,
            notification_row_count,
            status_indicator_count,
            prompt_input_footer::footer_has_items(
                input_mode.get(),
                show_vim_insert_footer,
                &footer_tasks_state,
                team_member_count,
            ),
            prompt_input_footer_left_side::left_side_row_count(
                &footer_tasks_state,
                exit_hint.is_some(),
                false,
                input_mode.get(),
                footer_permission_mode,
                team_member_count,
                !suppress_hint && !show_vim_insert_footer,
                props.is_loading,
                footer_has_task_items,
            ),
        ) + crate::components::coordinator_agent_status::coordinator_task_panel_height(
            &tasks,
            &agent_name_registry,
        )
    };
    // Match CC PromptInput's natural-height behavior. In iocraft inline
    // main-screen, leaving this root unconstrained lets terminal-size syncs
    // combine with sibling `Messages` percent-width rows and stretch the prompt
    // to hundreds of blank rows. The height is derived from the same visible
    // subcomponents we render below: the bordered input box plus the
    // footer/suggestion rows.
    let queue_preview_commands = queued_commands
        .iter()
        .filter(|command| {
            crate::utils::message_queue_manager::is_queued_command_editable(command)
                && !prompt_input_queued_commands::is_idle_notification(&command.value)
        })
        .cloned()
        .collect::<Vec<_>>();
    // Each queued row sits inside its `QueuedMessageProvider`'s paddingX
    // (`QueuedMessageContext.tsx:34`, `:42`), none in the brief-only view.
    // The queue hides for a viewed agent, so `brief_owns_gap` (brief-only and
    // no agent in view, under the same build features) is that view wherever
    // the queue shows. There, a prompt row that takes the brief layout
    // (`UserPromptMessage.tsx:67-79`, which is `isBriefEnabled()` inlined) is
    // a `You` label line over its text indented by two
    // (`HighlightedThinkingText.tsx:34-42`).
    let queue_row_columns = text_input_columns
        .saturating_sub(if brief_owns_gap { 0 } else { 4 })
        .max(1);
    let brief_prompt_rows = brief_owns_gap && crate::tools::brief_tool::is_brief_enabled();
    let queue_height = if queued_commands_viewing_agent || queue_preview_commands.is_empty() {
        0
    } else {
        1 + prompt_input_queued_commands::process_queued_commands(&queue_preview_commands)
            .iter()
            .map(|command| {
                let (label_rows, columns) = if brief_prompt_rows && command.mode != "bash" {
                    (1, text_input_columns + 1)
                } else {
                    (0, queue_row_columns)
                };
                label_rows
                    + command
                        .value
                        .lines()
                        .map(|line| UnicodeWidthStr::width(line).div_ceil(columns).max(1))
                        .sum::<usize>()
                        .max(1)
            })
            .sum::<usize>()
    };
    let input_box_height = input_row_height + 2;
    let stash_height = usize::from(stashed_prompt.read().is_some());
    // CC PromptInput.tsx:2981-2985: `<Box marginTop={1} marginLeft={2}>` + one
    // dim line.
    let suppressed_dialogs_height = if props.has_suppressed_dialogs { 2 } else { 0 };
    let prompt_height =
        queue_height + suppressed_dialogs_height + stash_height + input_box_height + footer_height;
    // Fill viewing fields from AppState (not REPL dual props).
    let mut swarm_banner_input = props.swarm_banner_input.clone();
    if effective_viewing_agent_name.is_some() {
        swarm_banner_input.viewed_teammate_name = effective_viewing_agent_name.clone();
        swarm_banner_input.viewed_teammate_color = viewing_agent_color_name.clone();
    }
    if let Some((name, description, agent_type)) = viewed_named_agent {
        swarm_banner_input.background_agent_name = name;
        swarm_banner_input.background_agent_description = Some(description);
        swarm_banner_input.background_agent_color =
            crate::tools::agent_tool::agent_color_manager::get_agent_color(&agent_type);
    }
    let swarm_banner = use_swarm_banner::swarm_banner(&swarm_banner_input);
    let teammate_prompt_color = swarm_banner_input
        .teammate_color
        .as_deref()
        .and_then(parse_agent_color_name);
    let viewed_prompt_color = viewing_agent_color_name
        .as_deref()
        .and_then(parse_agent_color_name);
    let prompt_input_row = element! {
        View(
            flex_direction: FlexDirection::Row,
            width: 100pct,
            height: input_row_height as u32,
            overflow: Overflow::Hidden,
        ) {
            PromptInputModeIndicator(
                mode: input_mode.get(),
                is_loading: props.is_loading,
                viewing_agent_name: effective_viewing_agent_name.clone(),
                viewing_agent_color: viewed_prompt_color,
                teammate_color: teammate_prompt_color,
            )
            View(
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0f32,
                flex_shrink: 1.0f32,
                min_height: 1u32,
                height: input_row_height as u32,
                overflow: Overflow::Hidden,
            ) {
                #(if vim_enabled {
                    element! {
                        VimTextInput(
                            managed_input_state: Some(base_input_state.clone()),
                            value: Some(input),
                            cursor_offset: Some(cursor_offset),
                            focus: text_input_focused,
                            multiline: true,
                            columns: text_input_columns,
                            show_cursor: text_input_show_cursor,
                            placeholder: placeholder.clone(),
                            highlights: input_highlights.clone(),
                            argument_hint: typeahead_argument_hint.clone(),
                            initial_mode: Some(vim_mode.get()),
                            current_mode: vim_mode.get(),
                        )
                    }.into_any()
                } else {
                    element! {
                        BaseTextInput(
                            input_state: base_input_state,
                            value: input.to_string(),
                            focus: text_input_focused,
                            show_cursor: text_input_show_cursor,
                            terminal_focus: terminal_focus,
                            cursor_offset: cursor_offset.get(),
                            placeholder: placeholder,
                            argument_hint: typeahead_argument_hint.clone(),
                            highlights: input_highlights,
                        )
                    }.into_any()
                })
            }
        }
    }
    .into_any();
    let fast_border_text =
        build_fast_border_text(show_fast_icon, fast_icon_hint, fast_mode_cooldown, &theme);
    let prompt_input_box = if let Some(banner) = swarm_banner {
        let banner_color = theme.color(banner.bg_color);
        let banner_width = UnicodeWidthStr::width(banner.text.as_str());
        let leading = "─".repeat(usize::from(columns).saturating_sub(banner_width + 4));
        element! {
            View(flex_direction: FlexDirection::Column, width: 100pct, height: input_box_height as u32) {
                // Maps to: CC PromptInput.tsx:2990-3003. A color-only banner
                // keeps the colored border without mounting an empty name tag.
                #(if banner.text.is_empty() {
                    element! {
                        Text(content: "─".repeat(usize::from(columns)), color: banner_color, wrap: TextWrap::NoWrap)
                    }.into_any()
                } else {
                    element! {
                        View(flex_direction: FlexDirection::Row, height: 1u32, overflow: Overflow::Hidden) {
                            Text(content: leading, color: banner_color, wrap: TextWrap::NoWrap)
                            Text(content: format!(" {} ", banner.text), color: theme.inverse_text, background_color: banner_color, wrap: TextWrap::NoWrap)
                            Text(content: "──".to_string(), color: banner_color, wrap: TextWrap::NoWrap)
                        }
                    }.into_any()
                })
                #(prompt_input_row)
                Text(content: "─".repeat(usize::from(columns)), color: banner_color, wrap: TextWrap::NoWrap)
            }
        }.into_any()
    } else {
        element! {
            View(
                flex_direction: FlexDirection::Column,
                width: 100pct,
                height: input_box_height as u32,
                border_style: BorderStyle::Round,
                border_color: prompt_border_color(input_mode.get(), &theme),
                border_left: false,
                border_right: false,
                border_top: true,
                border_bottom: true,
                border_text: fast_border_text,
                overflow: Overflow::Hidden,
            ) {
                #(prompt_input_row)
            }
        }
        .into_any()
    };

    // Official PromptInput wraps with `marginTop={briefOwnsGap ? 0 : 1}`.
    // Keep margin on an outer shell so a fixed inner height + Overflow::Hidden
    // cannot collapse the blank row under LogoHeader on empty startup.
    let prompt_margin_top = if brief_owns_gap { 0u32 } else { 1u32 };
    element! {
        View(
            flex_direction: FlexDirection::Column,
            width: 100pct,
            margin_top: prompt_margin_top,
        ) {
            View(
                flex_direction: FlexDirection::Column,
                width: 100pct,
                height: prompt_height as u32,
                overflow: Overflow::Hidden,
            ) {
            PromptInputQueuedCommands(
                commands: Some(queued_commands.clone()),
                viewing_agent: queued_commands_viewing_agent,
            )
            // Maps to: CC PromptInput.tsx:2981-2985, between the queued
            // commands and the stash notice.
            #(props.has_suppressed_dialogs.then(|| element! {
                View(margin_top: 1u32, margin_left: 2u32) {
                    Text(content: "Waiting for permission…", dim: true, wrap: TextWrap::NoWrap)
                }
            }))
            PromptInputStashNotice(has_stash: stashed_prompt.read().is_some())
            #(prompt_input_box)

            #(if render_has_suggestions {
                // Maps to: CC `PromptInputFooter.tsx:149` — the suggestions
                // branch wraps the list in `<Box paddingX={2}>`. The padding is
                // the footer's, not the list's; the list still measures against
                // the full terminal width, as CC does.
                element! {
                    View(padding_left: 2u32, padding_right: 2u32) {
                        SuggestionList(
                            items: render_suggestions,
                            selected: typeahead_selected.get(),
                            max_column_width,
                        )
                    }
                }.into_any()
            } else if help_open.get() {
                element! {
                    PromptInputHelpMenu(
                        dim_color: true,
                        fixed_width: true,
                        padding_x: 2u32,
                    )
                }.into_any()
            } else {
                element! {
                    // Narrow FooterLayoutWake provider: only the Footer
                    // subtree (Footer / Notifications / MemoryUsageIndicator /
                    // SandboxPromptFooterHint) can reach the wake — layout
                    // flips wake PromptInput, not the whole tree.
                    ContextProvider(value: Context::owned(footer_layout_wake.clone())) {
                        // Maps to: CC PromptInput.tsx:3046-3056 — PromptInputFooter
                        // receives autoUpdaterResult/isAutoUpdating plus the
                        // onAutoUpdaterResult/onChangeIsUpdating callbacks.
                        prompt_input_footer::Footer(
                            api_key_status: props.api_key_status,
                            auto_updater_result: props.auto_updater_result.clone(),
                            is_auto_updating: is_auto_updating.get(),
                            on_auto_updater_result: props.on_auto_updater_result.clone(),
                            on_change_is_updating: on_change_is_updating.clone(),
                            debug: props.debug,
                            // Maps to: CC PromptInput.tsx:3069 `ideSelection={ideSelection}`.
                            ide_selection: props.ide_selection.clone(),
                            messages: props.messages.clone(),
                            exit_hint: exit_hint,
                            suppress_hint: !input_is_empty,
                            is_searching: history_search_active,
                            history_query: history_query,
                            history_failed_match: history_failed_match,
                            is_loading: props.is_loading,
                            // CC `:3060` `effectiveToolPermissionContext`.
                            permission_mode: footer_permission_mode,
                            status_indicator_count: status_indicator_count,
                            teammate_count: team_member_count,
                            // Maps to: CC PromptInput.tsx:3064-3068.
                            tasks_selected: tasks_selected,
                            teams_selected: teams_selected,
                            bridge_selected: bridge_selected,
                            teammate_footer_index: teammate_footer_index.get(),
                            vim_mode: show_vim_insert_footer.then(|| "INSERT".to_string()),
                            mode: input_mode.get(),
                            is_pasting: false,
                        )
                    }
                }.into_any()
            })
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::notifications::{Notification, NotificationPriority, NotificationsState};
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::cursor::Cursor;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, FeatureOverrideGuard, IsolatedModelOptions,
        TEST_ENV_LOCK, audience_tests,
    };
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use futures::{StreamExt, stream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// CC `PromptInput.tsx:598-619` `cachedTeams` — no teams pill without a
    /// team, or in in-process mode — and `TeamStatus.tsx:21-28`, which counts
    /// the team's teammates other than the lead.
    #[test]
    fn teams_pill_needs_a_team_and_a_pane_backend_like_official() {
        use crate::utils::swarm::backends::teammate_mode_snapshot::{
            TeammateMode, reset_teammate_mode_snapshot_for_test, set_cli_teammate_mode_override,
        };
        let _backend_lock = crate::utils::swarm::backends::registry::TEST_BACKEND_REGISTRY_LOCK
            .lock()
            .unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        crate::bootstrap::state::set_is_interactive(true);
        crate::utils::swarm::backends::registry::reset_backend_detection();
        reset_teammate_mode_snapshot_for_test();

        let mut team_context = crate::hooks::use_inbox_poller::InboxPollerTeamContext {
            team_name: "alpha".to_string(),
            team_file_path: String::new(),
            lead_agent_id: "team-lead@alpha".to_string(),
            self_agent_id: None,
            self_agent_name: None,
            is_leader: Some(true),
            self_agent_color: None,
            teammates: Default::default(),
        };
        for name in ["team-lead", "worker"] {
            team_context.teammates.insert(
                format!("{name}@alpha"),
                crate::hooks::use_inbox_poller::InboxPollerTeammateInfo {
                    name: name.to_string(),
                    ..Default::default()
                },
            );
        }
        set_cli_teammate_mode_override(TeammateMode::Tmux);
        // CC `:611-618`: the team, its teammates counted without the lead.
        assert_eq!(
            prompt_cached_teams(Some(&team_context)),
            vec![crate::utils::team_discovery::TeamSummary {
                name: "alpha".to_string(),
                member_count: 1,
                running_count: 0,
                idle_count: 0,
            }]
        );
        assert!(prompt_cached_teams(None).is_empty());
        assert_eq!(prompt_team_member_count(Some(&team_context)), 1);

        // The mode is a session snapshot taken on first read.
        reset_teammate_mode_snapshot_for_test();
        set_cli_teammate_mode_override(TeammateMode::InProcess);
        assert!(
            prompt_cached_teams(Some(&team_context)).is_empty(),
            "in-process mode navigates teammates with Shift+Up/Down instead"
        );
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn key_with_modifiers(code: KeyCode, modifiers: KeyModifiers) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, code);
        event.modifiers = modifiers;
        TerminalEvent::Key(event)
    }

    /// The input row: the last `❯` line on screen.
    fn input_row(canvas: &Canvas) -> String {
        canvas_lines(canvas)
            .into_iter()
            .rev()
            .find(|line| line.trim_start().starts_with('❯'))
            .unwrap_or_default()
    }

    /// CC `PromptInput.tsx:1444-1462`: with a teammate in view, the typed
    /// input goes to it through `onAgentSubmit` — trimmed at the end, the
    /// teammate's task with it — and not to the leader's submit. The input
    /// clears with nothing left to undo (`REPL.tsx:4798-4800`), the leader's
    /// stash stays stashed, and a suggestion that was on screen is settled.
    #[tokio::test(flavor = "current_thread")]
    async fn input_typed_while_viewing_a_teammate_goes_to_the_teammate_like_official() {
        // Every typed character a push, so the buffer holds the typed text
        // until `clearBuffer` empties it.
        crate::hooks::use_input_buffer::set_debounce_ms_for_test(0);
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.prompt_suggestion = crate::state::app_state_store::PromptSuggestionState {
            text: Some("run the tests".to_string()),
            shown_at: 1,
            ..Default::default()
        };
        Arc::make_mut(&mut initial.tasks).insert(
            "task-alpha".to_string(),
            Arc::new(crate::tasks::types::TaskState::InProcessTeammate(
                crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                    "task-alpha",
                    "alpha",
                    "team",
                ),
            )),
        );
        initial.viewing_agent_task_id = Some("task-alpha".to_string());
        let store = crate::state::store::AppStore::new(initial, None);
        let leader = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let agent = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let mut app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new({
                            let leader = leader.clone();
                            let agent = agent.clone();
                            move || {
                                let leader = leader.clone();
                                let agent = agent.clone();
                                // `KeyCountEcho` below the input: the barrier
                                // for a key that changes nothing on screen.
                                element! {
                                    View(flex_direction: FlexDirection::Column, width: 100pct) {
                                        View(width: 100pct) {
                                            PromptInput(
                                                on_submit: move |submission: PromptSubmission| {
                                                    leader.lock().unwrap().push(submission.text);
                                                },
                                                on_agent_submit: move |submission: AgentSubmission| {
                                                    agent.lock().unwrap().push((
                                                        submission.input,
                                                        submission.task.id().to_string(),
                                                    ));
                                                },
                                                on_exit: move |_| {},
                                            )
                                        }
                                        crate::utils::test_render::KeyCountEcho
                                    }
                                }
                                .into_any()
                            }
                        }),
                    )
                }
            }
        };
        let (keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(90, 24),
            ));
        frames.next().await.expect("the prompt ended");
        let ctrl = |ch: char| key_with_modifiers(KeyCode::Char(ch), KeyModifiers::CONTROL);
        // A draft stashed first, then the input for the teammate, typed a key
        // at a time as by hand: each a read of its own, each a push.
        let mut pressed = 0usize;
        for (typed, then) in [("draft", ctrl('s')), ("hello there ", key(KeyCode::Enter))] {
            for ch in typed.chars() {
                keys.try_send(key(KeyCode::Char(ch))).unwrap();
                pressed += 1;
                let echo = format!("keys={pressed} ");
                eprintln!("waiting for {echo:?} after {ch:?}");
                while !frames
                    .next()
                    .await
                    .expect("the prompt ended")
                    .to_string()
                    .contains(&echo)
                {}
            }
            let typed = typed.trim_end();
            keys.try_send(then).unwrap();
            pressed += 1;
            eprintln!("waiting for {typed:?} to leave the input");
            while input_row(&frames.next().await.expect("the prompt ended")).contains(typed) {}
        }
        assert_eq!(
            agent.lock().unwrap().as_slice(),
            [("hello there".to_string(), "task-alpha".to_string())]
        );
        assert!(leader.lock().unwrap().is_empty(), "the leader gets nothing");
        assert_eq!(
            store.get().prompt_suggestion,
            crate::state::app_state_store::PromptSuggestionState::default(),
            "the suggestion on screen is settled"
        );

        // Undo finds nothing to bring back — without the clear it would bring
        // back the input before the last key, `hello ther` — and then, a read
        // of its own, the stash fills the input. Deferred actions run in
        // order, so the undo is settled before the stash shows.
        keys.try_send(ctrl('_')).unwrap();
        pressed += 1;
        let echo = format!("keys={pressed} ");
        eprintln!("waiting for {echo:?} after the undo");
        loop {
            let frame = frames.next().await.expect("the prompt ended");
            let row = input_row(&frame);
            assert!(!row.contains("hello"), "undo brought the input back: {row}");
            if frame.to_string().contains(&echo) {
                break;
            }
        }
        keys.try_send(ctrl('s')).unwrap();
        eprintln!("waiting for the stashed draft");
        loop {
            let row = input_row(&frames.next().await.expect("the prompt ended"));
            assert!(!row.contains("hello"), "undo brought the input back: {row}");
            if row.contains("draft") {
                break;
            }
        }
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

    #[test]
    fn shell_badge_matches_official_background_and_terminal_gates() {
        use crate::tasks::local_shell_task::guards::LocalShellTaskState;
        use crate::tasks::types::TaskState;
        let shell = LocalShellTaskState {
            id: "shell-badge-fixture".into(),
            task_type: "local_bash".into(),
            status: "running".into(),
            description: "inspect files".into(),
            command: "ls -la".into(),
            result: None,
            notified: false,
            shell_command: None,
            unregister_cleanup: None,
            last_reported_total_lines: 0,
            is_backgrounded: false,
            agent_id: None,
            tool_use_id: None,
            kind: None,
            start_time_ms: 1234,
            end_time_ms: None,
        };
        for (status, backgrounded, expected) in [
            ("running", false, 0),
            ("pending", false, 0),
            ("running", true, 1),
            ("pending", true, 1),
            ("completed", true, 0),
            ("failed", true, 0),
            ("killed", true, 0),
        ] {
            let mut current = shell.clone();
            current.status = status.into();
            current.is_backgrounded = backgrounded;
            let tasks = std::collections::BTreeMap::from([(
                current.id.clone(),
                std::sync::Arc::new(TaskState::LocalShell(current)),
            )]);
            let items =
                crate::components::tasks::background_tasks_dialog::background_task_items(&tasks);
            let shells = items
                .into_iter()
                .filter(|item| item.category == BackgroundTaskCategory::Shell)
                .collect::<Vec<_>>();
            // CC tasks/types.ts:37-46 + BackgroundTaskStatus.tsx:49-57:
            // foreground progress registration is never a background badge.
            assert_eq!(
                shells.len(),
                expected,
                "{status}, backgrounded={backgrounded}"
            );
            if expected == 1 {
                assert_eq!(shells[0].start_time, 1234);
            }
        }
    }

    #[component]
    fn PromptWithNotification(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let notifications = hooks.use_state(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.notifications = std::sync::Arc::new(NotificationsState {
                current: Some(Notification::text(
                    "demo",
                    "Prompt notification visible",
                    NotificationPriority::Medium,
                )),
                queue: Vec::new(),
            });
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(notifications.read().clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 80u32) {
                            PromptInput(
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[derive(Default, Props)]
    struct PromptFastIconHarnessProps {
        enabled: bool,
    }

    #[component]
    fn PromptFastIconHarness(
        props: &PromptFastIconHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let enabled = props.enabled;
        let store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.fast_mode = enabled;
            crate::state::store::AppStore::new(initial, None)
        });
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 80u32) {
                            PromptInput(on_submit: move |_| {}, on_exit: move |_| {})
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn PromptWithClipboardImage() -> impl Into<AnyElement<'static>> {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 80u32) {
                            PromptInput(
                                clipboard_image_override: Some(crate::utils::image_paste::ClipboardImage {
                                    base64: "AAAA".to_string(),
                                    media_type: "image/png".to_string(),
                                    dimensions: None,
                                }),
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn PromptWithStatusIndicators(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.verbose = true;
            crate::state::store::AppStore::new(initial, None)
        });
        // CC: tokenUsage derives from the messages prop (Notifications.tsx:80-83).
        let messages = hooks.use_const(|| {
            Arc::new(vec![crate::types::message::Message::Assistant(
                crate::types::message::AssistantMessage {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::AssistantContent::Text("hi".into())],
                    model: Some("claude".into()),
                    stop_reason: None,
                    usage: Some(crate::types::message::TokenUsage {
                        input_tokens: 100,
                        output_tokens: 23,
                        ..Default::default()
                    }),
                },
            )])
        });
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(width: 80u32) {
                            PromptInput(
                                debug: true,
                                messages: messages.clone(),
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn PromptWithMissingApiKey(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 80u32) {
                            PromptInput(
                                api_key_status: VerificationStatus::Missing,
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn PromptWithLiveCommandProps(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut system = hooks.use_context_mut::<SystemContext>();
        let mut tick = hooks.use_state(|| 0u8);
        let use_updated = tick.get() > 0;
        if tick.get() < 2 {
            tick += 1;
        } else {
            system.exit();
        }
        let initial = hooks.use_const(|| {
            Arc::new(vec![crate::services::mcp::client::mcp_command_for_test(
                "old",
                "prompt",
                Some("Old prompt"),
                &[],
            )])
        });
        let updated = hooks.use_const(|| {
            Arc::new(vec![crate::services::mcp::client::mcp_command_for_test(
                "new",
                "prompt",
                Some("New prompt"),
                &[],
            )])
        });
        let commands = if use_updated { updated } else { initial };

        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(width: 80u32) {
                            PromptInput(
                                commands: Some(commands.clone()),
                                initial_input: Some("/".to_string()),
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn PromptWithExternalEditorHint(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });

        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 40u32) {
                            PromptInput(
                                api_key_status: VerificationStatus::Valid,
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn build_fast_border_text_matches_official_top_end_shape_and_hint() {
        // chalk's level decides the escapes, as in CC; pin a truecolor one.
        chalk::set_stdout_level(3);
        let theme = *theme::current();
        assert!(build_fast_border_text(false, true, false, &theme).is_none());

        let border = build_fast_border_text(true, true, false, &theme).expect("border text");
        assert_eq!(border.position, BorderTextPosition::Top);
        assert_eq!(border.align, BorderTextAlign::End);
        assert_eq!(border.offset, 0);
        assert!(border.content.starts_with(' '));
        assert!(border.content.ends_with(' '));
        assert!(
            border
                .content
                .contains(crate::constants::figures::LIGHTNING_BOLT)
        );
        assert!(border.content.contains("\x1b[2m/fast\x1b[22m"));

        let cooldown = build_fast_border_text(true, false, true, &theme).expect("cooldown");
        assert!(cooldown.content.contains("\x1b[2m"));
        assert!(!cooldown.content.contains("/fast"));
    }

    #[test]
    fn fast_icon_condition_matches_official_feature_user_availability_gate() {
        assert!(!should_show_fast_icon(false, true, true, false));
        assert!(!should_show_fast_icon(true, false, true, false));
        assert!(!should_show_fast_icon(true, true, false, false));
        assert!(should_show_fast_icon(true, true, true, false));
        assert!(should_show_fast_icon(true, true, false, true));
    }

    #[test]
    fn fast_icon_renders_once_in_top_right_border_only_when_fast_mode_is_on() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_FAST_MODE");

        let off = element! { PromptFastIconHarness(enabled: false) }.render(Some(80));
        assert!(
            !off.to_string()
                .contains(crate::constants::figures::LIGHTNING_BOLT)
        );

        let on = element! { PromptFastIconHarness(enabled: true) }.render(Some(80));
        let lines = canvas_lines(&on);
        let icon_rows = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(crate::constants::figures::LIGHTNING_BOLT))
            .collect::<Vec<_>>();
        assert_eq!(icon_rows.len(), 1, "canvas=\n{}", lines.join("\n"));
        let (row, line) = icon_rows[0];
        assert!(
            row <= 2,
            "icon must be in the top prompt border: canvas=\n{}",
            lines.join("\n")
        );
        assert!(line.contains('─'), "icon row must be a border row: {line}");
        let icon_column = line
            .find(crate::constants::figures::LIGHTNING_BOLT)
            .expect("fast icon");
        assert!(icon_column >= 70, "icon must be right-aligned: {line}");
    }

    #[test]
    fn prompt_input_shift_tab_invokes_permission_mode_cycle_callback() {
        let current_theme = *theme::current();
        let cycle_count = Arc::new(AtomicUsize::new(0));
        let cycle_count_for_handler = cycle_count.clone();
        let mut key_event = KeyEvent::new(KeyEventKind::Press, KeyCode::Tab);
        key_event.modifiers = KeyModifiers::SHIFT;
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(width: 80u32) {
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                    on_permission_mode_cycle: {
                                        let cycle_count_for_handler = cycle_count_for_handler.clone();
                                        move |_| {
                                            cycle_count_for_handler.fetch_add(1, Ordering::SeqCst);
                                        }
                                    },
                                )
                            }
                        }.into_any()),
                    )
                }
            }
        }
        .into_any();
        play_keys(
            app,
            (80, 20),
            vec![KeyBatch::new(vec![TerminalEvent::Key(key_event)])],
        );

        assert_eq!(cycle_count.load(Ordering::SeqCst), 1);
    }

    fn prompt_after_events(is_local_command_ui_active: bool, events: Vec<TerminalEvent>) -> String {
        prompt_with_initial_after_events(None, None, None, None, is_local_command_ui_active, events)
    }

    /// One key per handled frame (`play_keys`); returns the prompt's text
    /// once the run has exited.
    fn prompt_with_initial_after_events(
        initial_input: Option<String>,
        controlled_input: Option<PromptInputTextUpdate>,
        insert_text: Option<PromptInputTextUpdate>,
        vim_enabled_override: Option<bool>,
        is_local_command_ui_active: bool,
        events: Vec<TerminalEvent>,
    ) -> String {
        prompt_with_initial_after_batches(
            initial_input,
            controlled_input,
            insert_text,
            vim_enabled_override,
            is_local_command_ui_active,
            KeyBatch::each(events),
        )
    }

    /// `prompt_with_initial_after_events` with the batches spelled out, for
    /// an action PromptInput runs after its key's frame: the six deferred
    /// actions (`PromptDeferredAction`) wait on a timer, so a batch waits
    /// for what the action shows before the run goes on or exits.
    fn prompt_with_initial_after_batches(
        initial_input: Option<String>,
        controlled_input: Option<PromptInputTextUpdate>,
        insert_text: Option<PromptInputTextUpdate>,
        vim_enabled_override: Option<bool>,
        is_local_command_ui_active: bool,
        batches: Vec<KeyBatch>,
    ) -> String {
        prompt_with_keybindings_after_batches(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            initial_input,
            controlled_input,
            insert_text,
            vim_enabled_override,
            is_local_command_ui_active,
            batches,
        )
    }

    /// `prompt_with_initial_after_batches` under a given keybinding runtime,
    /// for a test that binds keys the defaults do not.
    fn prompt_with_keybindings_after_batches(
        keybindings: crate::keybindings::keybinding_context::KeybindingRuntime,
        initial_input: Option<String>,
        controlled_input: Option<PromptInputTextUpdate>,
        insert_text: Option<PromptInputTextUpdate>,
        vim_enabled_override: Option<bool>,
        is_local_command_ui_active: bool,
        batches: Vec<KeyBatch>,
    ) -> String {
        let current_theme = *theme::current();
        let app = element! {
            ContextProvider(value: Context::owned(keybindings)) {
                ContextProvider(value: Context::owned(current_theme)) {
                    // PromptInput reads AppState and raises notifications, both
                    // of which are strict at the source. A harness that skips
                    // the Provider is not a lighter test — it is a different
                    // component tree than the one that ships.
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(width: 80u32) {
                                PromptInput(
                                    initial_input: initial_input.clone(),
                                    controlled_input: controlled_input.clone(),
                                    insert_text: insert_text.clone(),
                                    vim_enabled_override: vim_enabled_override,
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                    is_local_command_ui_active: is_local_command_ui_active,
                                )
                            }
                        }.into_any()),
                    )
                }
            }
        }
        .into_any();
        played_prompt_text(play_keys(app, (80, 20), batches))
    }

    /// The last frame of a `play_keys` run, without the key count it draws
    /// below the app.
    fn played_prompt_text(played: crate::utils::test_render::Played) -> String {
        canvas_lines(played.frames.last().expect("the run drew a frame"))
            .into_iter()
            .filter(|line| !line.starts_with("keys="))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The `chat:imagePaste` handler reads the clipboard on a thread, so the
    /// image attaches a render after its key (CC `handleImagePaste`,
    /// `:2100-2121`, awaits `getImageFromClipboard()` too): a batch after the
    /// paste waits for its chip.
    fn prompt_with_clipboard_image_after_batches(batches: Vec<KeyBatch>) -> String {
        let app = crate::keybindings::keybinding_provider_setup::test_keybinding_root(
            element!(PromptWithClipboardImage).into_any(),
        );
        played_prompt_text(play_keys(app, (80, 20), batches))
    }

    fn prompt_with_notification_after_events(events: Vec<TerminalEvent>) -> String {
        let current_theme = *theme::current();
        let app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                PromptWithNotification
            }
        }
        .into_any();
        played_prompt_text(play_keys(app, (80, 20), KeyBatch::each(events)))
    }

    /// Sends `events` in one batch, as one terminal read.
    fn prompt_with_external_editor_after_events(events: Vec<TerminalEvent>) -> String {
        let app = element!(PromptWithExternalEditorHint).into_any();
        played_prompt_text(play_keys(app, (40, 20), vec![KeyBatch::new(events)]))
    }

    /// Mounts PromptInput over `store` and plays `events` one key per handled
    /// frame, to the end of the run.
    fn drive_prompt_with_store(store: crate::state::store::AppStore, events: Vec<TerminalEvent>) {
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            PromptInput(
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }.into_any()),
                    )
                }
            }
        }
        .into_any();
        play_keys(app, (90, 24), KeyBatch::each(events));
    }

    /// Mounts PromptInput over `store` and plays `steps`, each key sent once
    /// a frame shows its needle (after the mount frame); returns once a frame
    /// satisfies `until`.
    fn drive_prompt_steps(
        store: crate::state::store::AppStore,
        steps: Vec<(String, TerminalEvent)>,
        until: impl Fn(&str) -> bool,
    ) {
        futures::executor::block_on(async move {
            let (keys, key_events) = async_channel::unbounded();
            let mut app = element! {
                ContextProvider(value: Context::owned(
                    crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                )) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        crate::state::app_state::AppStateProvider(
                            prebuilt_store: Some(store),
                            children: crate::state::app_state::ProviderChildren::new(|| element! {
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }.into_any()),
                        )
                    }
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(key_events).with_size(90, 24),
            ));
            let mut text = render_loop.next().await.expect("mount frame").to_string();
            for (needle, event) in steps {
                if !text.contains(&needle) {
                    eprintln!("prompt input: waiting for a frame showing {needle:?}");
                }
                while !text.contains(&needle) {
                    text = render_loop
                        .next()
                        .await
                        .expect("the prompt ended")
                        .to_string();
                }
                keys.try_send(event).expect("event channel open");
            }
            eprintln!("prompt input: waiting for the final frame");
            while !until(&text) {
                text = render_loop
                    .next()
                    .await
                    .expect("the prompt ended")
                    .to_string();
            }
        });
    }

    audience_tests!(
        #[test]
        fn prompt_input_model_picker_selection_matches_official_handle_model_select
    );

    /// CC `PromptInput.tsx:2610-2649` `handleModelSelect` over the picker's
    /// `(model, effort)`: PromptInput writes the model and clears the session
    /// override, turns fast mode off for a model without it, and notifies
    /// `Model set to ${modelDisplayString(model)}` for 3000 ms.
    fn prompt_input_model_picker_selection_matches_official_handle_model_select(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::utils::build_profile::{InternalCapability, has_internal_capability};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _isolated = IsolatedModelOptions::locked();
        let open = || key_with_modifiers(KeyCode::Char('p'), KeyModifiers::ALT);
        let closed = |text: &str| !text.contains("Select model");
        let notification = |store: &crate::state::store::AppStore| {
            store.get().notifications.current.as_ref().map(|current| {
                (
                    current.key.clone(),
                    current.text.clone(),
                    current.timeout_ms,
                )
            })
        };

        // The second entry: Sonnet 1M after the default for first-party
        // pay-as-you-go, the merged Opus 1M internally (`modelOptions.ts:325-341`,
        // `:272-288`).
        let (second, display) = if has_internal_capability(InternalCapability::Models) {
            ("opus[1m]", "opus[1m] (claude-opus-4-6[1m])")
        } else {
            ("sonnet[1m]", "sonnet[1m] (claude-sonnet-4-6[1m])")
        };
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        drive_prompt_steps(
            store.clone(),
            vec![
                (String::new(), open()),
                ("Select model".to_string(), key(KeyCode::Down)),
                ("❯ 2.".to_string(), key(KeyCode::Enter)),
            ],
            closed,
        );
        assert_eq!(store.get().main_loop_model.as_deref(), Some(second));
        assert_eq!(
            notification(&store),
            Some((
                "model-switched".to_string(),
                format!("Model set to {display}"),
                Some(3000)
            ))
        );

        // Fast mode on Opus, then Haiku: the initial `opus` is appended as the
        // current model after Haiku (`ModelPicker.tsx:105-118`), so one Up
        // reaches Haiku.
        let mut fast = crate::state::app_state_store::AppState::default();
        fast.main_loop_model = Some("opus".to_string());
        fast.main_loop_model_for_session = Some("opusplan".to_string());
        fast.fast_mode = true;
        let options =
            crate::components::model_picker::model_picker_options(Some("opus"), true, 120);
        let opus = options
            .iter()
            .position(|option| option.value == "opus")
            .expect("the current model is listed");
        assert_eq!(options[opus - 1].value, "haiku");
        let store = crate::state::store::AppStore::new(fast, None);
        drive_prompt_steps(
            store.clone(),
            vec![
                (String::new(), open()),
                ("Select model".to_string(), key(KeyCode::Up)),
                (format!("❯ {opus}."), key(KeyCode::Enter)),
            ],
            closed,
        );
        let state = store.get();
        assert_eq!(state.main_loop_model.as_deref(), Some("haiku"));
        assert_eq!(state.main_loop_model_for_session, None);
        assert!(!state.fast_mode);
        assert_eq!(
            notification(&store).map(|(_, text, _)| text),
            Some("Model set to haiku (claude-haiku-4-5-20251001) · Fast mode OFF".to_string())
        );
    }

    /// CC runs its render-body suggestion writes (`PromptInput.tsx:1515-1544`)
    /// above every dialog return (`:2778-2966`): a suggestion that arrives
    /// while the model picker is open, over a non-empty input, is suppressed
    /// then, not once the picker closes.
    #[test]
    fn prompt_suggestion_is_suppressed_while_the_model_picker_is_open() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _isolated = IsolatedModelOptions::locked();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let store_for_tree = store.clone();
        let suggestion = futures::executor::block_on(async move {
            let (keys, key_events) = async_channel::unbounded();
            let mut app = element! {
                ContextProvider(value: Context::owned(
                    crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                )) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        crate::state::app_state::AppStateProvider(
                            prebuilt_store: Some(store_for_tree),
                            children: crate::state::app_state::ProviderChildren::new(|| element! {
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }.into_any()),
                        )
                    }
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(key_events).with_size(90, 24),
            ));
            let mut text = render_loop.next().await.expect("mount frame").to_string();
            // A non-empty input is what makes the suggestion unshowable.
            keys.try_send(key(KeyCode::Char('x')))
                .expect("event channel open");
            while !text.contains("❯ x") {
                text = render_loop
                    .next()
                    .await
                    .expect("the prompt ended")
                    .to_string();
            }
            keys.try_send(key_with_modifiers(KeyCode::Char('p'), KeyModifiers::ALT))
                .expect("event channel open");
            while !text.contains("Select model") {
                text = render_loop
                    .next()
                    .await
                    .expect("the prompt ended")
                    .to_string();
            }
            store.replace_with(|state| {
                state.prompt_suggestion = crate::state::app_state_store::PromptSuggestionState {
                    text: Some("run the tests".to_string()),
                    prompt_id: Some("user_intent".to_string()),
                    ..Default::default()
                };
            });
            // The picker does not redraw for the suggestion; moving its focus
            // gives a frame rendered after the store change.
            keys.try_send(key(KeyCode::Down))
                .expect("event channel open");
            while !text.contains("❯ 2.") {
                text = render_loop
                    .next()
                    .await
                    .expect("the prompt ended")
                    .to_string();
            }
            store.get().prompt_suggestion.text.clone()
        });

        assert_eq!(suggestion, None);
    }

    #[test]
    fn prompt_suggestion_visibility_matches_official_empty_idle_gate() {
        // CC `:1515-1519` over the hook's suggestion, which is already none
        // while responding or typing (`usePromptSuggestion.ts:37-38`).
        let text = Some("run the tests");
        assert!(show_prompt_suggestion(text, true, false, false));
        assert!(!show_prompt_suggestion(None, true, false, false));
        assert!(!show_prompt_suggestion(Some(""), true, false, false));
        assert!(!show_prompt_suggestion(text, false, false, false));
        assert!(!show_prompt_suggestion(text, true, true, false));
        assert!(!show_prompt_suggestion(text, true, false, true));
    }

    #[derive(Default, Props)]
    struct SubmittingPromptProps {
        submitted: Option<Arc<std::sync::Mutex<Vec<String>>>>,
        /// Each submission's `speculation_accept`, as the speculation's id and
        /// the session's saved time.
        accepted: Option<Arc<std::sync::Mutex<Vec<Option<(String, u64)>>>>>,
        controlled_input: Option<PromptInputTextUpdate>,
    }

    /// PromptInput recording each submission and showing how many it has
    /// seen, so a submission draws a frame. Mounted under the providers
    /// PromptInput needs.
    #[component]
    fn SubmittingPrompt(
        props: &SubmittingPromptProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut count = hooks.use_state(|| 0usize);
        let submitted = props.submitted.clone().unwrap_or_default();
        let accepted = props.accepted.clone().unwrap_or_default();
        element! {
            View(flex_direction: FlexDirection::Column, width: 100pct) {
                PromptInput(
                    controlled_input: props.controlled_input.clone(),
                    on_submit: move |submission: PromptSubmission| {
                        submitted.lock().unwrap().push(submission.text);
                        accepted.lock().unwrap().push(
                            submission.speculation_accept.map(|accept| {
                                (accept.state.id, accept.speculation_session_time_saved_ms)
                            }),
                        );
                        count.set(count.get() + 1);
                    },
                    on_exit: move |_| {},
                )
                Text(content: format!("submitted={}", count.get()))
            }
        }
    }

    #[test]
    fn empty_enter_accepts_shown_prompt_suggestion_and_resets_state() {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.prompt_suggestion_enabled = true;
        initial.prompt_suggestion = crate::state::app_state_store::PromptSuggestionState {
            text: Some("run the tests".to_string()),
            prompt_id: Some("user_intent".to_string()),
            shown_at: 1,
            accepted_at: 0,
            generation_request_id: None,
        };
        let store = crate::state::store::AppStore::new(initial, None);
        let submitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let submitted_for_tree = submitted.clone();
        let accepted = Arc::new(std::sync::Mutex::new(Vec::<Option<(String, u64)>>::new()));
        let accepted_for_tree = accepted.clone();
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            element!(SubmittingPrompt(
                                submitted: Some(submitted_for_tree.clone()),
                                accepted: Some(accepted_for_tree.clone()),
                            ))
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        // Enter submits through a deferred action, after its key's frame.
        play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::new(vec![key(KeyCode::Enter)]),
                KeyBatch::after("submitted=1", Vec::new()),
            ],
        );

        assert_eq!(submitted.lock().unwrap().as_slice(), ["run the tests"]);
        // No speculation runs: an ordinary submit of the suggestion.
        assert_eq!(accepted.lock().unwrap().as_slice(), [None]);
        assert!(store.get().prompt_suggestion.text.is_none());
    }

    /// Puts an active speculation in `store` and returns its controller.
    fn install_active_speculation(
        store: &crate::state::store::AppStore,
    ) -> crate::tool::AbortController {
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
            state.speculation = crate::state::app_state_store::SpeculationState::Active(
                crate::state::app_state_store::ActiveSpeculationState {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    abort_controller: abort.clone(),
                    start_time: 0,
                    messages: Arc::new(std::sync::Mutex::new(Vec::new())),
                    written_paths: Arc::new(std::sync::Mutex::new(Default::default())),
                    boundary: None,
                    suggestion_length: 4,
                    tool_use_count: 0,
                    is_pipelined: false,
                    cache_safe_params: cache,
                    pipelined_suggestion: None,
                },
            );
        });
        abort
    }

    fn shown_suggestion_store(text: &str) -> crate::state::store::AppStore {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.prompt_suggestion_enabled = true;
        initial.prompt_suggestion = crate::state::app_state_store::PromptSuggestionState {
            text: Some(text.to_string()),
            prompt_id: Some("user_intent".to_string()),
            shown_at: 1,
            accepted_at: 0,
            generation_request_id: None,
        };
        crate::state::store::AppStore::new(initial, None)
    }

    /// CC `PromptInput.tsx:1352-1381`: the input matching the suggestion —
    /// here filled by Tab — with its speculation running accepts the
    /// speculation: the suggestion is marked accepted and kept
    /// (`logOutcomeAtSubmission(text, {skipReset: true})`), the speculation
    /// is not aborted, and the suggestion's text is submitted.
    #[test]
    fn tab_then_enter_accepts_the_running_speculation_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = shown_suggestion_store("run the tests");
        let abort = install_active_speculation(&store);
        store.replace_with(|state| state.speculation_session_time_saved_ms = 42);
        let speculation_id = match &store.get().speculation {
            crate::state::app_state_store::SpeculationState::Active(active) => active.id.clone(),
            crate::state::app_state_store::SpeculationState::Idle => unreachable!(),
        };
        let submitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let submitted_for_tree = submitted.clone();
        let accepted = Arc::new(std::sync::Mutex::new(Vec::<Option<(String, u64)>>::new()));
        let accepted_for_tree = accepted.clone();
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            element!(SubmittingPrompt(
                                submitted: Some(submitted_for_tree.clone()),
                                accepted: Some(accepted_for_tree.clone()),
                            ))
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        // The placeholder draws the suggestion before Tab too; the empty
        // input's shortcuts hint going away shows the input took it. Enter
        // submits through a deferred action, after its key's frame.
        play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::after("? for shortcuts", vec![key(KeyCode::Tab)]),
                KeyBatch::until(
                    "the input filled with the suggestion",
                    |text| text.contains("❯ run the tests") && !text.contains("? for shortcuts"),
                    vec![key(KeyCode::Enter)],
                ),
                KeyBatch::after("submitted=1", Vec::new()),
            ],
        );

        assert_eq!(submitted.lock().unwrap().as_slice(), ["run the tests"]);
        // `:1367-1380`: the speculation and the session's saved time go to the
        // REPL with the submit.
        assert_eq!(
            accepted.lock().unwrap().as_slice(),
            [Some((speculation_id, 42))]
        );
        let state = store.get();
        assert_eq!(
            state.prompt_suggestion.text.as_deref(),
            Some("run the tests")
        );
        assert!(state.prompt_suggestion.accepted_at > 0);
        assert!(matches!(
            state.speculation,
            crate::state::app_state_store::SpeculationState::Active(_)
        ));
        assert!(!abort.is_aborted());
    }

    /// CC `:1352-1381` with `REPL.tsx:4477-4482`: an accepted speculation is
    /// submitted as the suggestion itself — in bash mode too, not as a shell
    /// command.
    #[test]
    fn an_accepted_speculation_in_bash_mode_submits_the_suggestion_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = shown_suggestion_store("run the tests");
        let abort = install_active_speculation(&store);
        let submitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let submitted_for_tree = submitted.clone();
        let bash_mode = PromptInputTextUpdate {
            revision: 1,
            text: String::new(),
            mode: Some(PromptInputMode::Bash),
            pasted_contents: None,
            cursor_offset: None,
        };
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            element!(SubmittingPrompt(
                                submitted: Some(submitted_for_tree.clone()),
                                controlled_input: Some(bash_mode.clone()),
                            ))
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::after("Enter shell command", vec![key(KeyCode::Enter)]),
                KeyBatch::after("submitted=1", Vec::new()),
            ],
        );

        assert_eq!(submitted.lock().unwrap().as_slice(), ["run the tests"]);
        assert!(!abort.is_aborted());
    }

    /// CC `:1225-1231`: arrow-key history sets the entry through `onChange`,
    /// which cancels a running speculation (`:1160-1161`) — unlike Tab's
    /// `trackAndSetInput`.
    #[test]
    fn arrow_key_history_aborts_the_running_speculation_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        prompt_history::add_to_history("an earlier prompt");
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let abort = install_active_speculation(&store);
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            PromptInput(on_submit: move |_| {}, on_exit: move |_| {})
                        }.into_any()),
                    )
                }
            }
        }
        .into_any();
        let played = play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::new(vec![key(KeyCode::Up)]),
                KeyBatch::after("❯ an earlier prompt", Vec::new()),
            ],
        );

        assert!(abort.is_aborted(), "{}", played.settled.last().unwrap());
        assert!(matches!(
            store.get().speculation,
            crate::state::app_state_store::SpeculationState::Idle
        ));
    }

    /// CC `:1155`: `onChange` closes the help, so a history entry set
    /// through it does too.
    #[test]
    fn arrow_key_history_closes_the_help_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        prompt_history::add_to_history("an earlier prompt");
        let text = prompt_with_initial_after_batches(
            None,
            None,
            None,
            None,
            false,
            vec![
                KeyBatch::new(vec![key(KeyCode::Char('?'))]),
                KeyBatch::after("! for bash mode", vec![key(KeyCode::Up)]),
                KeyBatch::after("❯ an earlier prompt", Vec::new()),
            ],
        );

        assert!(!text.contains("! for bash mode"), "canvas=\n{text}");
    }

    /// CC `:1445-1447`: whatever path calls `onSubmit` — here the text
    /// input's own Enter, with no keybinding runtime — a shown suggestion is
    /// settled at submission and reset. (Typing has already aborted any
    /// speculation, `:1162`; the reset's own abort is the hook's test.)
    #[test]
    fn the_text_inputs_own_submit_settles_a_shown_suggestion_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = shown_suggestion_store("run the tests");
        let submitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let submitted_for_tree = submitted.clone();
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        element!(SubmittingPrompt(submitted: Some(submitted_for_tree.clone())))
                            .into_any()
                    }),
                )
            }
        }
        .into_any();
        play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::new(vec![key(KeyCode::Char('x'))]),
                KeyBatch::after("❯ x", vec![key(KeyCode::Enter)]),
                KeyBatch::after("submitted=1", Vec::new()),
            ],
        );

        assert_eq!(submitted.lock().unwrap().as_slice(), ["x"]);
        assert!(store.get().prompt_suggestion.text.is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn normal_typing_aborts_active_speculation() {
        // Mirror the process runtime published by the production entrypoint.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let abort = install_active_speculation(&store);
        let mut app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            PromptInput(on_submit: move |_| {}, on_exit: move |_| {})
                        }.into_any()),
                    )
                }
            }
        };
        let events = stream::iter(vec![key(KeyCode::Char('x'))]);
        let mut render_loop =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(90, 24),
            ));
        // The reset lands from a task the keystroke spawns, with no frame of
        // its own: a store listener reports each change, and the loop keeps
        // drawing (and its futures running) until the typed 'x' is on screen
        // and the store is idle.
        let (changed, changes) = async_channel::unbounded::<()>();
        let _listener = store.subscribe(Arc::new(move || {
            let _ = changed.try_send(());
        }));
        let idle = || {
            matches!(
                store.get().speculation,
                crate::state::app_state_store::SpeculationState::Idle
            )
        };
        let mut typed = false;
        while !(typed && idle()) {
            eprintln!("speculation: waiting (typed frame seen: {typed})");
            let frame = crate::utils::race(
                async { Some(render_loop.next().await.expect("the prompt ended")) },
                async {
                    let _ = changes.recv().await;
                    None
                },
            )
            .await;
            if let Some(canvas) = frame {
                typed |= canvas_lines(&canvas).join("\n").contains("❯ x");
            }
        }

        assert!(abort.is_aborted());
        assert!(matches!(
            store.get().speculation,
            crate::state::app_state_store::SpeculationState::Idle
        ));
    }

    #[test]
    fn prompt_input_thinking_actions_update_runtime_owner_state() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let thinking_store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        drive_prompt_with_store(
            thinking_store.clone(),
            vec![
                key_with_modifiers(KeyCode::Char('t'), KeyModifiers::ALT),
                key(KeyCode::Down),
                key(KeyCode::Enter),
            ],
        );
        assert_eq!(thinking_store.get().thinking_enabled, Some(false));

        // CC PromptInput.tsx:2735-2737: cancelling leaves the mode alone.
        let cancelled_thinking_store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        drive_prompt_with_store(
            cancelled_thinking_store.clone(),
            vec![
                key_with_modifiers(KeyCode::Char('t'), KeyModifiers::ALT),
                key(KeyCode::Down),
                key(KeyCode::Esc),
            ],
        );
        assert_eq!(cancelled_thinking_store.get().thinking_enabled, None);

        let fast_store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        drive_prompt_with_store(
            fast_store.clone(),
            vec![
                key_with_modifiers(KeyCode::Char('o'), KeyModifiers::ALT),
                key(KeyCode::Tab),
                key(KeyCode::Enter),
            ],
        );
        assert!(fast_store.get().fast_mode);
    }

    #[test]
    fn prompt_input_chat_actions_open_model_and_thinking_boundaries() {
        // Selecting a thinking mode posts a timed notification.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let model = prompt_after_events(
            false,
            vec![key_with_modifiers(KeyCode::Char('p'), KeyModifiers::ALT)],
        );
        assert!(model.contains("Select model"), "canvas=\n{model}");

        let thinking = prompt_after_events(
            false,
            vec![key_with_modifiers(KeyCode::Char('t'), KeyModifiers::ALT)],
        );
        assert!(
            thinking.contains("Toggle thinking mode"),
            "canvas=\n{thinking}"
        );
        // CC :2713-2737: selecting and cancelling both close the toggle.
        for closing in [
            vec![key(KeyCode::Down), key(KeyCode::Enter)],
            vec![key(KeyCode::Esc)],
        ] {
            let mut events = vec![key_with_modifiers(KeyCode::Char('t'), KeyModifiers::ALT)];
            events.extend(closing);
            let closed = prompt_after_events(false, events);
            assert!(
                !closed.contains("Toggle thinking mode"),
                "canvas=\n{closed}"
            );
        }

        let fast = prompt_after_events(
            false,
            vec![key_with_modifiers(KeyCode::Char('o'), KeyModifiers::ALT)],
        );
        assert!(
            fast.contains("Fast mode (research preview)"),
            "canvas=\n{fast}"
        );
    }

    #[test]
    fn prompt_input_image_paste_action_inserts_live_image_chip() {
        let paste_key = if cfg!(windows) {
            key_with_modifiers(KeyCode::Char('v'), KeyModifiers::ALT)
        } else {
            key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL)
        };
        let text = prompt_with_clipboard_image_after_batches(vec![
            KeyBatch::new(vec![paste_key]),
            KeyBatch::after("[Image #1]", vec![key(KeyCode::Char('x'))]),
        ]);
        assert!(text.contains("[Image #1] x"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_applies_controlled_and_cursor_insertion_revisions_once() {
        let text = prompt_with_initial_after_events(
            Some("draft".to_string()),
            Some(PromptInputTextUpdate {
                revision: 1,
                text: "owner".to_string(),
                ..Default::default()
            }),
            Some(PromptInputTextUpdate {
                revision: 2,
                text: "voice".to_string(),
                ..Default::default()
            }),
            None,
            false,
            Vec::new(),
        );
        assert!(text.contains("❯ owner voice"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_history_suppression_matches_official_navigation_and_reactivation() {
        // CC PromptInput.tsx:1245-1286,1508 and useTypeahead.tsx:684-688:
        // history suppresses the suggestion state, not just the dropdown.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        prompt_history::add_to_history("/help");
        prompt_history::add_to_history("/resume");
        assert_eq!(prompt_history::get_history()[0].display, "/resume");

        let older = prompt_after_events(false, vec![key(KeyCode::Up), key(KeyCode::Up)]);
        assert!(older.contains("❯ /help"), "canvas=\n{older}");
        let newer = prompt_after_events(
            false,
            vec![
                key(KeyCode::Up),
                key(KeyCode::Up),
                key(KeyCode::Down),
                key(KeyCode::Down),
            ],
        );
        assert!(newer.contains("❯ /resume"), "canvas=\n{newer}");

        let draft = prompt_with_initial_after_events(
            Some("saved draft".into()),
            None,
            None,
            Some(false),
            false,
            vec![
                key(KeyCode::Up),
                key(KeyCode::Up),
                key(KeyCode::Down),
                key(KeyCode::Down),
            ],
        );
        assert!(draft.contains("❯ saved draft"), "canvas=\n{draft}");

        let suggestions = prompt_after_events(
            false,
            vec![
                key(KeyCode::Up),
                key(KeyCode::Down),
                key(KeyCode::Down),
                key(KeyCode::Char('/')),
            ],
        );
        let fresh = prompt_after_events(false, vec![key(KeyCode::Char('/'))]);
        assert_eq!(
            suggestions, fresh,
            "returning to the draft restores the fresh slash dropdown"
        );
    }

    #[test]
    fn prompt_input_arrows_matches_official_cursor_before_history() {
        // CC useTextInput.ts:269-315 and Cursor.ts:353-407,511-551.
        // Use the real PromptInput + default keybinding runtime: the old
        // top-level history registration intercepted Up before this edit.
        let up = prompt_with_initial_after_events(
            Some("abcd\nefgh".into()),
            None,
            None,
            Some(false),
            false,
            vec![
                key(KeyCode::Left),
                key(KeyCode::Left),
                key(KeyCode::Up),
                key(KeyCode::Char('X')),
            ],
        );
        assert!(up.contains("abXcd") && up.contains("efgh"), "canvas=\n{up}");
        let down = prompt_with_initial_after_events(
            Some("abcd\nefgh".into()),
            None,
            None,
            Some(false),
            false,
            vec![
                key(KeyCode::Left),
                key(KeyCode::Left),
                key(KeyCode::Up),
                key(KeyCode::Down),
                key(KeyCode::Char('X')),
            ],
        );
        assert!(
            down.contains("abcd") && down.contains("efXgh"),
            "canvas=\n{down}"
        );
        let boundary = prompt_with_initial_after_events(
            Some("abcd".into()),
            None,
            None,
            Some(false),
            false,
            vec![
                key(KeyCode::Left),
                key(KeyCode::Up),
                key(KeyCode::Char('X')),
            ],
        );
        assert!(boundary.contains("Xabcd"), "canvas=\n{boundary}");
    }

    #[test]
    fn prompt_input_vim_normal_mode_navigation_and_delete_are_live() {
        let text = prompt_with_initial_after_events(
            Some("abc".to_string()),
            None,
            None,
            Some(true),
            false,
            vec![
                key(KeyCode::Esc),
                key(KeyCode::Char('h')),
                key(KeyCode::Char('x')),
            ],
        );
        assert!(text.contains("❯ ab"), "canvas=\n{text}");
        assert!(!text.contains("-- NORMAL --"), "canvas=\n{text}");
        assert!(!text.contains("abc"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_vim_delete_operator_removes_logical_line() {
        let text = prompt_with_initial_after_events(
            Some("one\ntwo".to_string()),
            None,
            None,
            Some(true),
            false,
            vec![
                key(KeyCode::Esc),
                key(KeyCode::Char('d')),
                key(KeyCode::Char('d')),
            ],
        );
        assert!(text.contains("❯ one"), "canvas=\n{text}");
        assert!(!text.contains("two"), "canvas=\n{text}");
    }

    /// CC `onChange`'s pushes (`PromptInput.tsx:1148-1193`): none for `?`;
    /// at the start of the input, none for one mode character and one for a
    /// mode-prefixed value over an empty input, a longer insertion into a
    /// non-empty input falling through to the general rule; otherwise one
    /// when the value, tabs made four spaces, differs from the input.
    #[test]
    fn on_change_pushes_as_official() {
        assert!(!on_change_pushes("", 0, "?"));
        assert!(!on_change_pushes("ls", 0, "!ls"));
        assert!(on_change_pushes("", 0, "! gcloud"));
        assert!(on_change_pushes("ls", 0, "!!ls"));
        // Not at the start: the general rule.
        assert!(on_change_pushes("ls", 2, "ls!"));
        assert!(on_change_pushes("a", 1, "ab"));
        assert!(!on_change_pushes("a    b", 1, "a\tb"));
        assert!(on_change_pushes("a  b", 1, "a\tb"));
        // One more UTF-16 unit (2 → 3) is a single-character insertion,
        // where bytes (2 → 5) and characters (2 → 2) are not.
        assert!(!on_change_pushes("ab", 0, "!😀"));
    }

    /// CC `handleUndo` (`PromptInput.tsx:1716-1725`) over `useInputBuffer`:
    /// each typed character pushes the input it was typed into, and undo
    /// takes the entry before the current one (`useInputBuffer.ts:99-111`) —
    /// after `x` and `y` that is the input before `x`, the entry pushed for
    /// `y` being skipped, as in CC. The keys arrive one at a time, a render
    /// between them, as typed; the debounce is zeroed so the two characters
    /// are two pushes; undo is a deferred action, waited for on screen.
    #[test]
    fn prompt_input_undo_returns_the_entry_before_the_current_one_like_official() {
        crate::hooks::use_input_buffer::set_debounce_ms_for_test(0);
        let undo = || key_with_modifiers(KeyCode::Char('_'), KeyModifiers::CONTROL);
        let mut batches = KeyBatch::each(vec![key(KeyCode::Char('x')), key(KeyCode::Char('y'))]);
        batches.push(KeyBatch::after("❯ draftxy", vec![undo()]));
        batches.push(KeyBatch::until(
            "back to the input before x",
            |text| text.contains("❯ draft") && !text.contains("❯ draftx"),
            Vec::new(),
        ));
        let text = prompt_with_initial_after_batches(
            Some("draft".to_string()),
            None,
            None,
            None,
            false,
            batches,
        );
        assert!(text.contains("❯ draft"), "canvas=\n{text}");
        assert!(!text.contains("❯ draftx"), "canvas=\n{text}");
    }

    /// `canUndo` (`useInputBuffer.ts:124`) wants a second entry: after one
    /// edit undo does nothing. And a stash is CC's `trackAndSetInput`
    /// (`:1791-1810`), not a push: after stashing and restoring there is
    /// still one entry, so undo does nothing again, and a character typed
    /// then makes the second — undo now goes back to the input before `x`.
    /// Undo and stash are pressed apart (two reads, as by hand); deferred
    /// actions run in order, so each undo is settled before the stash after
    /// it shows.
    #[test]
    fn prompt_input_undo_needs_two_entries_and_a_stash_is_not_one_like_official() {
        crate::hooks::use_input_buffer::set_debounce_ms_for_test(0);
        const STASHED: &str = "Stashed (auto-restores after submit)";
        let undo = || key_with_modifiers(KeyCode::Char('_'), KeyModifiers::CONTROL);
        let stash = || key_with_modifiers(KeyCode::Char('s'), KeyModifiers::CONTROL);
        let text = prompt_with_initial_after_batches(
            Some("draft".to_string()),
            None,
            None,
            None,
            false,
            vec![
                KeyBatch::new(vec![key(KeyCode::Char('x'))]),
                KeyBatch::after("❯ draftx", vec![undo()]),
                KeyBatch::new(vec![stash()]),
                KeyBatch::after(STASHED, vec![stash()]),
                KeyBatch::after("❯ draftx", vec![undo()]),
                KeyBatch::new(vec![stash()]),
                KeyBatch::after(STASHED, vec![stash()]),
                KeyBatch::after("❯ draftx", vec![key(KeyCode::Char('z'))]),
                KeyBatch::after("❯ draftxz", vec![undo()]),
                KeyBatch::until(
                    "back to the input before x",
                    |text| text.contains("❯ draft") && !text.contains("❯ draftx"),
                    Vec::new(),
                ),
            ],
        );
        assert!(text.contains("❯ draft"), "canvas=\n{text}");
        assert!(!text.contains("❯ draftx"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_stash_action_stashes_and_restores_prompt() {
        // Stash is a deferred action: each one is waited for on screen.
        const STASHED: &str = "Stashed (auto-restores after submit)";
        let stash = || key_with_modifiers(KeyCode::Char('s'), KeyModifiers::CONTROL);
        let stashed = prompt_with_initial_after_batches(
            Some("draft".to_string()),
            None,
            None,
            None,
            false,
            vec![
                KeyBatch::new(vec![stash()]),
                KeyBatch::after(STASHED, Vec::new()),
            ],
        );
        assert!(stashed.contains(STASHED), "canvas=\n{stashed}");
        assert!(!stashed.contains("❯ draft"), "canvas=\n{stashed}");

        let restored = prompt_with_initial_after_batches(
            Some("draft".to_string()),
            None,
            None,
            None,
            false,
            vec![
                KeyBatch::new(vec![stash()]),
                KeyBatch::after(STASHED, vec![stash()]),
                KeyBatch::after("❯ draft", Vec::new()),
            ],
        );
        assert!(restored.contains("❯ draft"), "canvas=\n{restored}");
        assert!(!restored.contains(STASHED), "canvas=\n{restored}");
    }

    /// `QUICK_SEARCH` is off in the production build (SrcRef
    /// `scripts/build.ts:71`): ctrl+shift+p and ctrl+shift+f are no default
    /// bindings and open nothing (`defaultBindings.ts:50-59`).
    #[test]
    fn the_production_build_has_no_quick_search_keybindings() {
        let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        for key in ['p', 'f'] {
            let text = prompt_after_events(
                false,
                vec![key_with_modifiers(KeyCode::Char(key), ctrl_shift)],
            );
            assert!(!text.contains("Quick Open"), "canvas=\n{text}");
            assert!(!text.contains("Global Search"), "canvas=\n{text}");
            assert!(text.contains(PROMPT_CHAR), "canvas=\n{text}");
        }
    }

    /// Off, a key the user binds to the actions still opens nothing: the
    /// keybindings are inactive and the dialogs unmounted
    /// (`PromptInput.tsx:2202-2224`, `:2806`).
    #[test]
    fn the_production_build_opens_no_quick_search_dialog_on_a_user_binding() {
        use crate::keybindings::types::{ContextName, ParsedBinding};
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        for (key, action) in [
            ("ctrl+shift+p", "app:quickOpen"),
            ("ctrl+shift+f", "app:globalSearch"),
        ] {
            bindings.push(ParsedBinding {
                chord: crate::keybindings::parser::parse_chord(key),
                action: Some(action.to_string()),
                context: ContextName::Global,
            });
        }
        let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        for key in ['p', 'f'] {
            let text = prompt_with_keybindings_after_batches(
                crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings.clone()),
                None,
                None,
                None,
                None,
                false,
                KeyBatch::each(vec![key_with_modifiers(KeyCode::Char(key), ctrl_shift)]),
            );
            assert!(!text.contains("Quick Open"), "canvas=\n{text}");
            assert!(!text.contains("Global Search"), "canvas=\n{text}");
        }
    }

    /// Under QUICK_SEARCH (`PromptInput.tsx:2199-2224`, `:2806-2827`). Set
    /// before the first prompt mounts and held for the whole test: a mounted
    /// prompt's keybinding activity and render branches must not change under
    /// it (PORTING's build-feature test rule 4).
    #[test]
    fn prompt_input_search_keybindings_open_live_local_dialogs() {
        let _quick_search = FeatureOverrideGuard::set(FeatureFlag::QuickSearch, true);
        let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;

        let quick = prompt_after_events(
            false,
            vec![key_with_modifiers(KeyCode::Char('p'), ctrl_shift)],
        );
        assert!(quick.contains("Quick Open"), "canvas=\n{quick}");
        assert!(quick.contains("Start typing to search"), "canvas=\n{quick}");

        let global = prompt_after_events(
            false,
            vec![key_with_modifiers(KeyCode::Char('f'), ctrl_shift)],
        );
        assert!(global.contains("Global Search"), "canvas=\n{global}");
        assert!(global.contains("Type to search"), "canvas=\n{global}");

        let ctrl_r = || {
            prompt_after_events(
                false,
                vec![key_with_modifiers(
                    KeyCode::Char('r'),
                    KeyModifiers::CONTROL,
                )],
            )
        };
        // The production build has HISTORY_PICKER off (SrcRef
        // `scripts/build.ts:50`): ctrl+r is useHistorySearch's inline search
        // (`useHistorySearch.ts:236-241`), not the picker.
        let inline = ctrl_r();
        assert!(inline.contains("search prompts:"), "canvas=\n{inline}");
        assert!(!inline.contains("Search prompts"), "canvas=\n{inline}");

        // A build with it on: the picker (`PromptInput.tsx:2226-2238`). Set
        // before the prompt mounts.
        let _feature = FeatureOverrideGuard::set(FeatureFlag::HistoryPicker, true);
        let history = ctrl_r();
        assert!(history.contains("Search prompts"), "canvas=\n{history}");
        if prompt_history::get_history().is_empty() {
            assert!(history.contains("No history yet"), "canvas=\n{history}");
        } else {
            assert!(!history.contains("No history yet"), "canvas=\n{history}");
        }
    }

    /// Under QUICK_SEARCH, so the suppression is what keeps the dialog shut.
    #[test]
    fn prompt_input_search_keybindings_are_suppressed_for_local_command_ui() {
        let _quick_search = FeatureOverrideGuard::set(FeatureFlag::QuickSearch, true);
        let text = prompt_after_events(
            true,
            vec![key_with_modifiers(
                KeyCode::Char('p'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
        );
        assert!(!text.contains("Quick Open"), "canvas=\n{text}");
        assert!(text.contains(PROMPT_CHAR), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_wires_footer_status_indicators_from_context() {
        let text = element!(PromptWithStatusIndicators)
            .render(Some(80))
            .to_string();

        assert!(text.contains("Debug mode"), "canvas=\n{text}");
        assert!(text.contains("123 tokens"), "canvas=\n{text}");
    }

    #[test]
    fn slash_highlights_matches_official_validity_in_prompt_and_bash() {
        // CC PromptInput.tsx:768-776 and commands.ts:688-702: exact internal
        // name, display name or alias; no hidden, mode or dropdown gate.
        let current_theme = *theme::current();
        let mut help = crate::commands::help::command();
        help.aliases = vec!["h".into()];
        help.user_facing_name = Some("help-visible".into());
        let mut hidden = crate::commands::help::command();
        hidden.name = "secret".into();
        hidden.is_hidden = true;
        let commands = Arc::new(vec![help, hidden]);
        for mode in [PromptInputMode::Prompt, PromptInputMode::Bash] {
            for (value, expected_tokens) in [
                ("/sdasdasdasdasd tail", vec![]),
                ("/printf %s RWF_CONTINUED_D_0909", vec![]),
                ("/hel tail", vec![]),
                ("/HELP tail", vec![]),
                ("src/help (/help) /123 /_help / tail", vec![]),
                ("/help tail", vec!["/help"]),
                ("/help-visible tail", vec!["/help-visible"]),
                ("/h tail", vec!["/h"]),
                ("/secret tail", vec!["/secret"]),
                ("ask /help, /h tail", vec!["/help", "/h"]),
                ("/help/file tail", vec!["/help"]),
                ("/help:unknown tail", vec![]),
            ] {
                let commands = Arc::clone(&commands);
                let canvas = element! {
                    ContextProvider(value: Context::owned(current_theme)) {
                        crate::state::app_state::AppStateProvider(
                            children: crate::state::app_state::ProviderChildren::new(move || element! {
                                View(width: 120u32) {
                                    PromptInput(
                                        commands: Some(Arc::clone(&commands)),
                                        controlled_input: Some(PromptInputTextUpdate {
                                            revision: 1, text: value.into(), mode: Some(mode),
                                            cursor_offset: Some(value.len()), ..Default::default()
                                        }),
                                        vim_enabled_override: Some(false),
                                        on_submit: move |_| {}, on_exit: move |_| {},
                                    )
                                }
                            }.into_any()),
                        )
                    }
                }.render(Some(120));
                let lines = canvas_lines(&canvas);
                let (row, column) = lines
                    .iter()
                    .enumerate()
                    .find_map(|(row, line)| {
                        line.find(value).map(|column| {
                            (row, unicode_width::UnicodeWidthStr::width(&line[..column]))
                        })
                    })
                    .unwrap_or_else(|| panic!("input missing: {value:?}, canvas={lines:?}"));
                // These cases are ASCII, so input bytes and canvas columns agree.
                for offset in 0..value.len() {
                    let expected = expected_tokens.iter().any(|token| {
                        let start = value.rfind(*token).unwrap();
                        (start..start + token.len()).contains(&offset)
                    });
                    let color = canvas
                        .resolved_text_style(column + offset, row)
                        .and_then(|style| style.color);
                    assert_eq!(
                        color == Some(current_theme.color(ThemeColorKey::Suggestion)),
                        expected,
                        "mode={mode:?} input={value:?} offset={offset} color={color:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn slash_highlights_matches_official_utf16_and_priority() {
        // CC PromptInput.tsx:904-912 and JS string offsets; slash priority 5
        // must remain below the overlapping /btw warning highlight (15).
        let value = "😀 /help";
        let highlights = combined_highlights(value, value.len(), &[5..10]);
        let command = highlights
            .iter()
            .find(|h| h.color == Some(ThemeColorKey::Suggestion))
            .unwrap();
        assert_eq!((command.start, command.end, command.priority), (3, 8, 5));
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                shimmered_input::HighlightedInput(
                    text: "/btw".to_string(), highlights: combined_highlights("/btw", 4, &[0..4]),
                )
            }
        }
        .render(Some(40));
        assert_eq!(
            canvas.resolved_text_style(0, 0).unwrap().color,
            Some(current_theme.color(ThemeColorKey::Warning))
        );
    }

    fn rainbow_count(value: &str) -> usize {
        combined_highlights(value, 0, &[])
            .iter()
            .filter(|highlight| highlight.shimmer_color.is_some())
            .count()
    }

    /// CC `:735-738`, `:953-994` in the production build: ultrathink is a
    /// whole word (`\bultrathink\b`), and ultrareview is not highlighted
    /// (`isUltrareviewEnabled()` is off).
    #[test]
    fn prompt_highlights_whole_ultrathink_words_only() {
        assert_eq!(rainbow_count("go ultrathink"), "ultrathink".len());
        assert_eq!(rainbow_count("UltraThink, then"), "ultrathink".len());
        assert_eq!(rainbow_count("ultrathinking"), 0);
        assert_eq!(rainbow_count("please ultrareview this"), 0);
    }

    /// The ultrathink trigger's byte offsets become the UTF-16 indices
    /// ShimmeredInput takes: after an astral emoji and a space it starts at 3.
    #[test]
    fn prompt_highlights_place_ultrathink_in_utf16_units() {
        let rainbow: Vec<(usize, usize)> = combined_highlights("😀 ultrathink", 0, &[])
            .into_iter()
            .filter(|highlight| highlight.shimmer_color.is_some())
            .map(|highlight| (highlight.start, highlight.end))
            .collect();
        assert_eq!(rainbow.first(), Some(&(3, 4)));
        assert_eq!(rainbow.last(), Some(&(12, 13)));
        assert_eq!(rainbow.len(), "ultrathink".len());
    }

    /// Without the build feature nothing is highlighted.
    #[test]
    fn prompt_highlights_no_ultrathink_without_its_build_feature() {
        let _ultrathink = FeatureOverrideGuard::set(FeatureFlag::Ultrathink, false);
        assert_eq!(rainbow_count("go ultrathink"), 0);
    }

    /// `(key, text, priority, timeout)` of the notification under `key`,
    /// current or queued.
    fn notification_keyed(
        store: &crate::state::store::AppStore,
        key: &str,
    ) -> Option<(String, NotificationPriority, Option<u64>)> {
        let notifications = store.get().notifications.clone();
        notifications
            .current
            .iter()
            .chain(notifications.queue.iter())
            .find(|notification| notification.key == key)
            .map(|notification| {
                (
                    notification.text.clone(),
                    notification.priority,
                    notification.timeout_ms,
                )
            })
    }

    fn typed(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|ch| key(KeyCode::Char(ch))).collect()
    }

    fn fresh_store() -> crate::state::store::AppStore {
        crate::state::store::AppStore::new(crate::state::app_state_store::AppState::default(), None)
    }

    /// CC `PromptInput.tsx:1033-1045` with ULTRATHINK on, as in the
    /// production build: the keyword raises an immediate five-second notice,
    /// and deleting it takes the notice away.
    #[test]
    fn typing_ultrathink_notifies_that_effort_is_high_for_the_turn() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = fresh_store();
        drive_prompt_with_store(store.clone(), typed("ultrathink"));
        assert_eq!(
            notification_keyed(&store, "ultrathink-active"),
            Some((
                "Effort set to high for this turn".to_string(),
                NotificationPriority::Immediate,
                Some(5000)
            ))
        );

        let store = fresh_store();
        let mut events = typed("ultrathink");
        events.push(key(KeyCode::Backspace));
        drive_prompt_with_store(store.clone(), events);
        assert_eq!(notification_keyed(&store, "ultrathink-active"), None);
    }

    /// Without the build feature the keyword raises nothing. Set before
    /// mounting.
    #[test]
    fn no_effort_notification_without_ultrathink() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _ultrathink = FeatureOverrideGuard::set(FeatureFlag::Ultrathink, false);
        let store = fresh_store();
        drive_prompt_with_store(store.clone(), typed("ultrathink"));
        assert_eq!(notification_keyed(&store, "ultrathink-active"), None);
    }

    /// CC `:1060-1069`: in the production build `isUltrareviewEnabled()` is
    /// off, so the keyword raises nothing.
    #[test]
    fn the_production_build_raises_no_ultrareview_notification() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let store = fresh_store();
        drive_prompt_with_store(store.clone(), typed("ultrareview"));
        assert_eq!(notification_keyed(&store, "ultrareview-active"), None);
    }

    /// Where `/ultrareview` is enabled the keyword points at it. Set before
    /// mounting.
    #[test]
    fn typing_ultrareview_points_at_the_command_where_it_is_enabled() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _ultrareview = FeatureOverrideGuard::set(FeatureFlag::UltrareviewConfig, true);
        let store = fresh_store();
        drive_prompt_with_store(store.clone(), typed("ultrareview"));
        assert_eq!(
            notification_keyed(&store, "ultrareview-active"),
            Some((
                "Run /ultrareview after Claude finishes to review these changes in the cloud"
                    .to_string(),
                NotificationPriority::Immediate,
                Some(5000)
            ))
        );
    }

    /// Where `/ultrareview` is enabled, its keyword is highlighted as CC's
    /// trigger finder places it.
    #[test]
    fn prompt_highlights_ultrareview_where_it_is_enabled() {
        let _ultrareview = FeatureOverrideGuard::set(FeatureFlag::UltrareviewConfig, true);
        assert_eq!(
            rainbow_count("please ultrareview this"),
            "ultrareview".len()
        );
        assert_eq!(rainbow_count("what is ultrareview?"), 0);
    }

    #[test]
    fn prompt_highlights_cover_commands_image_chips_and_thinking_keywords() {
        let value = "/help [Image #1] ultrathink";
        let positions = image_ref_positions(value);
        assert_eq!(positions.len(), 1);
        let (chip_start, chip_end) = positions[0];
        // Cursor parked after `]` — chip must stay plain (official default).
        let at_end = combined_highlights(value, chip_end, &[0..5]);
        assert!(at_end.iter().any(|highlight| {
            highlight.start == 0
                && highlight.end == 5
                && highlight.color == Some(ThemeColorKey::Suggestion)
        }));
        assert!(
            !at_end.iter().any(|highlight| highlight.inverse),
            "image chip is not inverted unless cursor is at chip.start"
        );
        assert_eq!(
            at_end
                .iter()
                .filter(|highlight| highlight.shimmer_color.is_some())
                .count(),
            "ultrathink".len()
        );

        // Cursor at chip.start — selected/invert state for backspace.
        let selected = combined_highlights(value, chip_start, &[0..5]);
        let chip = selected
            .iter()
            .find(|highlight| highlight.inverse)
            .expect("selected image chip highlight");
        assert_eq!(chip.color, None);
        assert_eq!(chip.priority, 8);
        assert_eq!(chip.start, value[..chip_start].encode_utf16().count());
        assert_eq!(chip.end, value[..chip_end].encode_utf16().count());

        assert_eq!(
            snap_cursor_inside_image_ref(value, chip_start + 2, &positions),
            chip_start
        );
        assert_eq!(
            snap_cursor_inside_image_ref(value, chip_end - 2, &positions),
            chip_end
        );
    }

    #[test]
    fn prompt_input_text_columns_match_borderless_prompt_prefix_width() {
        assert_eq!(prompt_text_input_columns(80), 77);
        assert_eq!(prompt_text_input_columns(2), 1);

        let full_width_text = "a".repeat(76);
        let wrapped_text = "a".repeat(77);
        assert_eq!(
            Cursor::from_text(full_width_text, prompt_text_input_columns(80), 76)
                .render_lines(None, "")
                .len(),
            1,
            "CC passes columns - 3 and Cursor reserves one more cursor cell"
        );
        assert_eq!(
            Cursor::from_text(wrapped_text, prompt_text_input_columns(80), 77)
                .render_lines(None, "")
                .len(),
            2,
            "the 77th text cell should wrap after CC's outer and cursor reservations"
        );
    }

    #[test]
    fn prompt_input_uses_full_width_border_box_like_official() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 125u32) {
                            PromptInput(
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                            )
                        }
                    }.into_any()),
                )
            }
        }
        .render(Some(125));

        assert_eq!(canvas.width(), 125);
        let border_rows = (0..canvas.height())
            .filter(|row| {
                canvas.cell(0, *row).and_then(|cell| cell.text()) == Some("─")
                    && canvas.cell(124, *row).and_then(|cell| cell.text()) == Some("─")
            })
            .collect::<Vec<_>>();

        assert!(
            border_rows.len() >= 2,
            "prompt input should render full-width top and bottom borders"
        );
        assert_eq!(
            canvas
                .cell(0, border_rows[0] + 1)
                .and_then(|cell| cell.text()),
            Some(PROMPT_CHAR),
            "the prompt indicator should start at the border content edge"
        );
    }

    #[test]
    fn prompt_input_renders_live_swarm_banner_projection() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        View(width: 80u32) {
                            PromptInput(
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                                swarm_banner_input: use_swarm_banner::SwarmBannerInput {
                                    standalone_name: Some("reviewer".to_string()),
                                    standalone_color: Some("purple".to_string()),
                                    ..Default::default()
                                },
                            )
                        }
                    }.into_any()),
                )
            }
        }
        .render(Some(80));
        let text = canvas.to_string();
        assert!(text.contains(" reviewer "), "canvas=\n{text}");
        assert!(text.lines().filter(|line| line.contains('─')).count() >= 2);
    }

    /// The next frame. One that never comes leaves the test to the harness
    /// timeout.
    async fn next_frame<S>(frames: &mut S) -> Canvas
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        frames.next().await.expect("the prompt ended")
    }

    /// Frames until one satisfies `done`, as a named step printed to stderr,
    /// so a step whose frame never comes names itself when the harness times
    /// the test out (the panel's tick keeps drawing frames meanwhile).
    async fn frame_until<S>(
        frames: &mut S,
        step: &str,
        mut done: impl FnMut(&Canvas) -> bool,
    ) -> Canvas
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        eprintln!("coordinator panel: waiting for {step}");
        loop {
            let frame = frames.next().await.expect("the prompt ended");
            if done(&frame) {
                return frame;
            }
        }
    }

    /// A local agent task for the coordinator panel tests, started a minute
    /// ago plus `start` ms: a running row's elapsed time then changes every
    /// second, so the panel's tick keeps drawing frames.
    fn panel_agent(
        id: &str,
        status: &str,
        start: u64,
        description: &str,
    ) -> crate::tasks::local_agent_task::LocalAgentTaskState {
        let mut task = crate::tasks::local_agent_task::local_agent_task_state_for_test(id, status);
        let start = crate::utils::task::framework::now_ms().saturating_sub(60_000) + start;
        task.start_time_ms = start;
        task.end_time_ms = (status != "running").then_some(start + 3_000);
        task.description = description.to_string();
        task
    }

    /// PromptInput over `store`, with `footer:close` bound to `x` in the
    /// Footer context when `bind_close` (CC binds it nowhere by default),
    /// counting the task dialog opens in `dialogs`.
    fn coordinator_prompt(
        store: crate::state::store::AppStore,
        bind_close: bool,
        dialogs: Arc<AtomicUsize>,
    ) -> AnyElement<'static> {
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        if bind_close {
            bindings.push(crate::keybindings::types::ParsedBinding {
                chord: crate::keybindings::parser::parse_chord("x"),
                action: Some("footer:close".to_string()),
                context: crate::keybindings::types::ContextName::Footer,
            });
        }
        element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings)
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let dialogs = dialogs.clone();
                            element! {
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                    set_show_bashes_dialog: move |open: bool| {
                                        if open {
                                            dialogs.fetch_add(1, Ordering::SeqCst);
                                        }
                                    },
                                )
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any()
    }

    fn coordinator_store(
        tasks: Vec<crate::tasks::types::TaskState>,
        names: &[(&str, &str)],
    ) -> crate::state::store::AppStore {
        let mut initial = crate::state::app_state_store::AppState::default();
        for task in tasks {
            Arc::make_mut(&mut initial.tasks).insert(task.id().to_string(), Arc::new(task));
        }
        for (name, agent_id) in names {
            Arc::make_mut(&mut initial.agent_name_registry)
                .insert(name.to_string(), crate::types::ids::as_agent_id(*agent_id));
        }
        initial.footer_selection = Some(FooterItem::Tasks);
        crate::state::store::AppStore::new(initial, None)
    }

    audience_tests!(
        #[tokio::test(flavor = "current_thread")]
        async fn coordinator_panel_lists_agents_and_footer_keys_steer_them_like_official
    );

    /// CC `PromptInputFooter.tsx:227` with `CoordinatorAgentStatus.tsx` and
    /// the footer keys at `PromptInput.tsx:2257-2338`: on ant builds the
    /// panel lists `main` and the background agents under the footer, the
    /// tasks pill starts on `main` when no other background task shows a
    /// pill, down moves into the rows, Enter views the selected agent and,
    /// back on `main`, the leader. External builds have no panel.
    async fn coordinator_panel_lists_agents_and_footer_keys_steer_them_like_official(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::constants::figures::{BLACK_CIRCLE, PAUSE_ICON, PLAY_ICON};
        let is_internal = crate::utils::build_profile::build_audience().is_internal();
        let figures = crate::constants::figures::get();
        let store = coordinator_store(
            vec![
                crate::tasks::types::TaskState::LocalAgent(panel_agent(
                    "arunning",
                    "running",
                    10,
                    "scan the tree",
                )),
                crate::tasks::types::TaskState::LocalAgent(panel_agent(
                    "adone",
                    "completed",
                    20,
                    "write the notes",
                )),
            ],
            &[("scout", "arunning")],
        );
        let dialogs = Arc::new(AtomicUsize::new(0));
        let mut app = coordinator_prompt(store.clone(), false, dialogs.clone());
        let (keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 30),
            ));
        let main_selected = format!("{} {BLACK_CIRCLE} main", figures.pointer);
        let first = next_frame(&mut frames).await;

        if !is_internal {
            // `"external" === 'ant'` is false: no panel, no rows, and the
            // index stays on the pill.
            let text = canvas_lines(&first).join("\n");
            assert!(!text.contains(" main"), "{text}");
            assert!(!text.contains("scan the tree"), "{text}");
            assert_eq!(store.get().coordinator_task_index, -1);
            return;
        }

        // Only panel agents run, so there is no pill and `main` is the
        // first selectable row (`:544-567`); the rows sort by start time.
        // The left side points at the panel (`PromptInputFooterLeftSide
        // .tsx:589-599`) with `↓ to manage`: it is handed `pillSelected`
        // (`PromptInputFooter.tsx:193`), false once the pointer is in the
        // panel.
        let mut text = canvas_lines(&first).join("\n");
        if !text.contains(&main_selected) {
            let frame = frame_until(&mut frames, "main selected", |frame| {
                canvas_lines(frame).join("\n").contains(&main_selected)
            })
            .await;
            text = canvas_lines(&frame).join("\n");
        }
        assert_eq!(store.get().coordinator_task_index, 0);
        assert!(text.contains("↓ to manage"), "{text}");
        let rows = text
            .lines()
            .skip_while(|line| !line.contains(" main"))
            .take(3)
            .map(str::trim_end)
            .collect::<Vec<_>>();
        assert!(
            rows[1].starts_with(&format!(
                "  {} scout: scan the tree {PLAY_ICON} ",
                figures.circle
            )),
            "{rows:#?}"
        );
        assert_eq!(
            rows[2],
            format!("  {} write the notes {PAUSE_ICON} 3s", figures.circle),
            "{rows:#?}"
        );
        // The budget holds the input box above the panel: its rule lines
        // are both on screen.
        assert!(
            text.lines().filter(|line| line.contains('─')).count() >= 2,
            "{text}"
        );

        // Down selects the first agent row and shows its hint. Each key waits
        // for the frame drawn in the state it acts on, since the handlers
        // read the render they were made in.
        keys.try_send(key(KeyCode::Down)).unwrap();
        let frame = frame_until(&mut frames, "first agent row selected", |frame| {
            canvas_lines(frame)
                .join("\n")
                .contains(&format!("{} {} scout:", figures.pointer, figures.circle))
        })
        .await;
        let text = canvas_lines(&frame).join("\n");
        assert!(text.contains("· x to stop"), "{text}");
        assert_eq!(store.get().coordinator_task_index, 1);

        // Enter views it; up and Enter on `main` return to the leader.
        keys.try_send(key(KeyCode::Enter)).unwrap();
        frame_until(&mut frames, "agent viewed", |frame| {
            store.get().viewing_agent_task_id.as_deref() == Some("arunning")
                && canvas_lines(frame)
                    .join("\n")
                    .contains(&format!("{} {BLACK_CIRCLE} scout:", figures.pointer))
        })
        .await;
        keys.try_send(key(KeyCode::Up)).unwrap();
        frame_until(&mut frames, "main selected again", |frame| {
            canvas_lines(frame)
                .join("\n")
                .contains(&format!("{} {} main", figures.pointer, figures.circle))
        })
        .await;
        keys.try_send(key(KeyCode::Enter)).unwrap();
        frame_until(&mut frames, "leader viewed", |_| {
            store.get().viewing_agent_task_id.is_none()
        })
        .await;
        assert_eq!(dialogs.load(Ordering::SeqCst), 0);
    }

    /// CC `PromptInput.tsx:2369-2391` `footer:close`, bound by the user: on
    /// the row being viewed it types `x` through `onChange`, which deselects
    /// the footer; on a finished row it dismisses it and steps the index
    /// back; on a running row it stops the agent. The coordinator panel is
    /// internal-audience only, so the test holds that audience.
    #[tokio::test(flavor = "current_thread")]
    async fn footer_close_types_dismisses_or_stops_like_official() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let store = coordinator_store(
            vec![
                crate::tasks::types::TaskState::LocalAgent(panel_agent(
                    "arunning",
                    "running",
                    10,
                    "scan the tree",
                )),
                crate::tasks::types::TaskState::LocalAgent(panel_agent(
                    "adone",
                    "completed",
                    20,
                    "write the notes",
                )),
            ],
            &[],
        );
        let dialogs = Arc::new(AtomicUsize::new(0));
        let mut app = coordinator_prompt(store.clone(), true, dialogs.clone());
        let (keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 30),
            ));
        let pointer = crate::constants::figures::get().pointer;
        frame_until(&mut frames, "main selected", |_| {
            store.get().coordinator_task_index == 0
        })
        .await;

        // View the running agent, then `x` on its own row types into the
        // input and leaves the footer. Each key waits for a frame drawn in
        // the state it acts on: the handlers read the render they were made
        // in, as CC's `useKeybindings` closures do.
        keys.try_send(key(KeyCode::Down)).unwrap();
        frame_until(&mut frames, "first agent row selected", |frame| {
            canvas_lines(frame)
                .join("\n")
                .contains(&format!("{pointer} "))
                && store.get().coordinator_task_index == 1
        })
        .await;
        keys.try_send(key(KeyCode::Enter)).unwrap();
        frame_until(&mut frames, "agent viewed", |_| {
            store.get().viewing_agent_task_id.as_deref() == Some("arunning")
        })
        .await;
        keys.try_send(key(KeyCode::Char('x'))).unwrap();
        frame_until(&mut frames, "x typed into the input", |frame| {
            input_row(frame).contains('x')
        })
        .await;
        assert_eq!(store.get().footer_selection, None);
        assert_eq!(
            store.get().tasks["arunning"].status(),
            "running",
            "the viewed agent is not stopped"
        );

        // Back in the footer on the finished row: `x` dismisses it and the
        // index steps back to the running row.
        crate::state::teammate_view_helpers::exit_teammate_view(&store);
        store.replace_with(|state| {
            state.footer_selection = Some(FooterItem::Tasks);
            state.coordinator_task_index = 2;
        });
        frame_until(&mut frames, "finished row selected", |frame| {
            canvas_lines(frame).join("\n").contains("x to clear")
        })
        .await;
        keys.try_send(key(KeyCode::Char('x'))).unwrap();
        // `x to stop` is the running row's own hint: the frame is drawn at
        // the stepped-back index, which the next key's handler then reads.
        frame_until(&mut frames, "finished row dismissed", |frame| {
            let state = store.get();
            let dismissed = match state.tasks.get("adone").map(|task| task.as_ref()) {
                Some(crate::tasks::types::TaskState::LocalAgent(task)) => {
                    task.evict_after == Some(0)
                }
                _ => true,
            };
            dismissed
                && state.coordinator_task_index == 1
                && canvas_lines(frame).join("\n").contains("x to stop")
        })
        .await;

        // `x` on the running row stops it: `stopOrDismissAgent` aborts its
        // controller and leaves the state for the run loop to settle
        // (`teammateViewHelpers.ts:123-126`); the index stays. The abort
        // draws nothing, so the wait is on the controller's abort event,
        // with frames read meanwhile so the loop handles the key.
        let running_abort = match store.get().tasks["arunning"].as_ref() {
            crate::tasks::types::TaskState::LocalAgent(task) => task.abort_controller.clone(),
            _ => panic!("the running agent is a local agent"),
        };
        let (abort_seen, aborts) = async_channel::unbounded::<()>();
        // Dropping the registration removes the listener.
        let _abort_listener = running_abort.add_abort_listener(move |_| {
            let _ = abort_seen.try_send(());
        });
        keys.try_send(key(KeyCode::Char('x'))).unwrap();
        eprintln!("coordinator panel: waiting for running agent aborted");
        while !running_abort.is_aborted() {
            crate::utils::race(
                async {
                    frames.next().await.expect("the prompt ended");
                },
                async {
                    let _ = aborts.recv().await;
                },
            )
            .await;
        }
        assert_eq!(store.get().tasks["arunning"].status(), "running");
        assert_eq!(store.get().coordinator_task_index, 1);
        assert_eq!(dialogs.load(Ordering::SeqCst), 0);
    }

    /// CC `PromptInput.tsx:544-567`, `:629-635`, `PromptInputFooter.tsx:
    /// 124-132`: with another background task showing a pill, the index
    /// starts on the pill (-1) and the pill is highlighted; with only
    /// finished panel agents the tasks footer item stays, held by the panel's
    /// rows. The coordinator panel is internal-audience only, so the test
    /// holds that audience.
    #[tokio::test(flavor = "current_thread")]
    async fn the_pill_and_the_panel_share_the_tasks_selection_like_official() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let shell = crate::tasks::local_shell_task::guards::LocalShellTaskState {
            id: "bshell".into(),
            task_type: "local_bash".into(),
            status: "running".into(),
            description: "a local shell".into(),
            command: "sleep 60".into(),
            result: None,
            notified: false,
            shell_command: None,
            unregister_cleanup: None,
            last_reported_total_lines: 0,
            is_backgrounded: true,
            agent_id: None,
            tool_use_id: None,
            kind: None,
            start_time_ms: 1,
            end_time_ms: None,
        };
        let store = coordinator_store(
            vec![
                crate::tasks::types::TaskState::LocalShell(shell),
                crate::tasks::types::TaskState::LocalAgent(panel_agent(
                    "arunning",
                    "running",
                    10,
                    "scan the tree",
                )),
            ],
            &[],
        );
        let mut app = coordinator_prompt(store.clone(), false, Arc::default());
        let (keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 30),
            ));
        let first = next_frame(&mut frames).await;
        assert_eq!(store.get().coordinator_task_index, -1);
        let text = canvas_lines(&first).join("\n");
        assert!(text.contains(" main"), "{text}");
        assert!(
            !text.contains(&format!("{} ", crate::constants::figures::get().pointer)),
            "no panel row is selected while the pill is: {text}"
        );
        keys.try_send(key(KeyCode::Down)).unwrap();
        frame_until(&mut frames, "down moves from the pill to main", |_| {
            store.get().coordinator_task_index == 0
        })
        .await;

        // Only a finished panel agent: no running task, yet the item stays.
        let store = coordinator_store(
            vec![crate::tasks::types::TaskState::LocalAgent(panel_agent(
                "adone",
                "completed",
                20,
                "write the notes",
            ))],
            &[],
        );
        let mut app = coordinator_prompt(store.clone(), false, Arc::default());
        let (_keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 30),
            ));
        let text = canvas_lines(&next_frame(&mut frames).await).join("\n");
        assert!(text.contains("write the notes"), "{text}");
        assert_eq!(store.get().footer_selection, Some(FooterItem::Tasks));
    }

    #[test]
    fn prompt_input_banner_names_a_viewed_local_agent_from_the_registry() {
        // CC useSwarmBanner.ts:108-122 — a viewed local agent shows its
        // registered name, else its description, over /rename's name, on
        // `getAgentColor(agentType) ?? 'cyan_FOR_SUBAGENTS_ONLY'`.
        crate::tools::agent_tool::agent_color_manager::set_agent_color(
            "banner-probe",
            Some(crate::tools::agent_tool::agent_color_manager::AgentColorName::Red),
        );
        let render = |registered: bool, agent_type: &str| {
            let mut task = crate::tasks::local_agent_task::local_agent_task_state_for_test(
                "aworker0000000001",
                "running",
            );
            task.description = "inspect files".to_string();
            task.agent_type = agent_type.to_string();
            let mut state = crate::state::app_state_store::AppState::default();
            Arc::make_mut(&mut state.tasks).insert(
                "aworker0000000001".to_string(),
                Arc::new(crate::tasks::types::TaskState::LocalAgent(task)),
            );
            state.viewing_agent_task_id = Some("aworker0000000001".to_string());
            if registered {
                Arc::make_mut(&mut state.agent_name_registry).insert(
                    "worker".to_string(),
                    crate::types::ids::as_agent_id("aworker0000000001"),
                );
            }
            let current_theme = *theme::current();
            element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        initial_state: Some(state),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            View(width: 80u32) {
                                PromptInput(
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                    swarm_banner_input: use_swarm_banner::SwarmBannerInput {
                                        standalone_name: Some("solo".to_string()),
                                        ..Default::default()
                                    },
                                )
                            }
                        }.into_any()),
                    )
                }
            }
            .render(Some(80))
        };
        let background_at = |canvas: &iocraft::Canvas, needle: &str| {
            let text = canvas.to_string();
            let (y, line) = text
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains(needle))?;
            let x = UnicodeWidthStr::width(&line[..line.find(needle)?]);
            canvas.cell(x, y).and_then(|cell| cell.background_color)
        };
        let current_theme = *theme::current();

        let canvas = render(true, "banner-probe");
        let text = canvas.to_string();
        assert!(text.contains(" @worker "), "canvas=\n{text}");
        assert!(!text.contains(" solo "), "canvas=\n{text}");
        assert_eq!(
            background_at(&canvas, "@worker"),
            Some(current_theme.color(ThemeColorKey::AgentRed))
        );
        let canvas = render(false, "general-purpose");
        let text = canvas.to_string();
        assert!(text.contains(" inspect files "), "canvas=\n{text}");
        assert_eq!(
            background_at(&canvas, "inspect files"),
            Some(current_theme.color(ThemeColorKey::AgentCyan))
        );
        crate::tools::agent_tool::agent_color_manager::set_agent_color("banner-probe", None);
    }

    #[test]
    fn prompt_input_color_only_banner_matches_official_empty_text_border() {
        // CC useSwarmBanner.ts:127-133 preserves color-only metadata;
        // PromptInput.tsx:2990-3003 alone decides whether to render the tag.
        // A whitespace name is truthy in JS and must retain its padded tag.
        for name in [None, Some(""), Some("reviewer"), Some(" ")] {
            let current_theme = *theme::current();
            let canvas = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(width: 80u32) {
                                PromptInput(
                                    swarm_banner_input: use_swarm_banner::SwarmBannerInput {
                                        standalone_name: name.map(str::to_string),
                                        standalone_color: Some("pink".to_string()),
                                        ..Default::default()
                                    },
                                )
                            }
                        }.into_any()),
                    )
                }
            }
            .render(Some(80));
            let text = canvas.to_string();
            let borders = text
                .lines()
                .enumerate()
                .filter(|(_, line)| line.starts_with('─'))
                .collect::<Vec<_>>();
            assert_eq!(borders.len(), 2, "name={name:?}, canvas=\n{text}");
            let (row, top) = borders[0];
            assert_eq!(borders[1].1, "─".repeat(80));
            if name.is_none_or(str::is_empty) {
                assert_eq!(top, "─".repeat(80), "name={name:?}");
                for column in 0..80 {
                    let style = canvas.resolved_text_style(column, row).unwrap();
                    assert_eq!(
                        style.color,
                        Some(current_theme.color(ThemeColorKey::AgentPink))
                    );
                    assert_eq!(canvas.cell(column, row).unwrap().background_color, None);
                }
            } else {
                assert!(top.contains(&format!(" {} ", name.unwrap())));
                assert!(top.ends_with("──"));
            }
        }
    }

    #[test]
    fn prompt_input_refreshes_suggestions_when_live_merged_commands_change() {
        let canvases = futures::executor::block_on(
            element!(PromptWithLiveCommandProps)
                .mock_terminal_render_loop(MockTerminalConfig::default().with_size(80, 20))
                .collect::<Vec<_>>(),
        );
        let rendered = canvases
            .last()
            .expect("mock render should produce a final canvas")
            .to_string();

        assert!(
            rendered.contains("/new:prompt (MCP)"),
            "canvas=\n{rendered}"
        );
        assert!(
            !rendered.contains("/old:prompt (MCP)"),
            "canvas=\n{rendered}"
        );
    }

    #[derive(Default, Props)]
    struct PromptSuppressedDialogsHarnessProps {
        suppressed: bool,
    }

    #[component]
    fn PromptSuppressedDialogsHarness(
        props: &PromptSuppressedDialogsHarnessProps,
        hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let _ = hooks;
        let suppressed = props.suppressed;
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(width: 80u32) {
                            PromptInput(
                                on_submit: move |_| {},
                                on_exit: move |_| {},
                                has_suppressed_dialogs: suppressed,
                            )
                        }
                    }.into_any()),
                )
            }
        }
    }

    // CC PromptInput.tsx:2981-2985: a permission dialog held back while the
    // user types leaves a dim "Waiting for permission…" above the input box.
    #[test]
    fn prompt_input_says_it_is_waiting_while_dialogs_are_suppressed() {
        let shown = element!(PromptSuppressedDialogsHarness(suppressed: true))
            .render(Some(80))
            .to_string();
        let lines: Vec<&str> = shown.lines().collect();
        let hint = lines
            .iter()
            .position(|line| line.trim() == "Waiting for permission…")
            .unwrap_or_else(|| panic!("hint missing:\n{shown}"));
        assert!(
            lines[hint].starts_with("  Waiting"),
            "marginLeft 2:\n{shown}"
        );
        let prompt = lines
            .iter()
            .position(|line| line.contains(PROMPT_CHAR))
            .expect("prompt line");
        assert!(hint < prompt, "hint sits above the input box:\n{shown}");

        let hidden = element!(PromptSuppressedDialogsHarness(suppressed: false))
            .render(Some(80))
            .to_string();
        assert!(
            !hidden.contains("Waiting for permission"),
            "canvas=\n{hidden}"
        );
    }

    #[test]
    fn prompt_input_renders_notifications_in_native_document_flow() {
        let text = element!(PromptWithNotification)
            .render(Some(80))
            .to_string();

        assert!(
            text.contains("Prompt notification visible"),
            "canvas=\n{text}"
        );
        assert!(text.contains(PROMPT_CHAR), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_passes_repl_api_key_status_through_footer_matches_official() {
        let text = element!(PromptWithMissingApiKey)
            .render(Some(80))
            .to_string();

        assert!(
            text.contains("Not logged in · Run /login"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn prompt_input_suppresses_notifications_while_suggestions_own_footer() {
        let text = prompt_with_notification_after_events(vec![key(KeyCode::Char('/'))]);

        assert!(
            !text.contains("Prompt notification visible"),
            "suggestions should hide the visible notification row; canvas=\n{text}"
        );
        assert!(
            text.contains('/'),
            "the prompt input should still render the typed suggestion trigger; canvas=\n{text}"
        );
    }

    /// [`prompt_canvas_with_queue`]'s last non-blank line.
    fn last_prompt_line_with_queue(queued: &[String], brief_only: bool) -> String {
        prompt_canvas_with_queue(queued, brief_only)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .to_string()
    }

    /// The first frame of PromptInput in an 80-column terminal, over a store
    /// whose view is `brief_only`, with `queued` in the command queue
    /// (cleared after). The caller holds `TEST_QUEUE_LOCK`.
    fn prompt_canvas_with_queue(queued: &[String], brief_only: bool) -> String {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.is_brief_only = brief_only;
        prompt_canvas_over(queued, initial)
    }

    /// [`prompt_canvas_with_queue`] over a given initial state.
    fn prompt_canvas_over(
        queued: &[String],
        initial: crate::state::app_state_store::AppState,
    ) -> String {
        crate::utils::message_queue_manager::clear_command_queue();
        for value in queued {
            crate::utils::message_queue_manager::enqueue(
                crate::utils::message_queue_manager::QueuedCommand::new(value.clone(), "prompt"),
            );
        }
        let mut app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        initial_state: Some(initial),
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(width: 80u32) {
                                PromptInput(on_submit: move |_| {}, on_exit: move |_| {})
                            }
                        }.into_any()),
                    )
                }
            }
        };
        // A terminal of 80 columns: the height estimate reads the terminal's
        // width, which a bare render does not have.
        let canvas = futures::executor::block_on(async {
            use futures::StreamExt as _;
            let mut frames = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(80, 120)),
            );
            frames.next().await.expect("the first frame").to_string()
        });
        crate::utils::message_queue_manager::clear_command_queue();
        canvas
    }

    /// CC `:449-458`, `:2979` with KAIROS_BRIEF on, as in the production
    /// build: the brief-only view's spinner owns the gap above the input, so
    /// the prompt starts at its border instead of a blank row.
    #[test]
    fn the_brief_only_view_owns_the_gap_above_the_prompt() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let first_line = |brief_only: bool| {
            prompt_canvas_with_queue(&[], brief_only)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
        };
        assert!(
            first_line(false).trim().is_empty(),
            "{:?}",
            first_line(false)
        );
        assert!(
            first_line(true).trim_start().starts_with('─'),
            "{:?}",
            first_line(true)
        );
    }

    /// Without the brief build features the view is never read: the gap
    /// stays. Set before mounting.
    #[test]
    fn the_prompt_keeps_its_gap_without_the_brief_build_features() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = prompt_canvas_with_queue(&[], true);
        let first_line = canvas.lines().next().unwrap_or_default();
        assert!(first_line.trim().is_empty(), "canvas=\n{canvas}");
    }

    /// KAIROS alone is the other arm of the build gate. Set before mounting.
    #[test]
    fn kairos_alone_lets_the_brief_only_view_own_the_gap() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, true);
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = prompt_canvas_with_queue(&[], true);
        let first_line = canvas.lines().next().unwrap_or_default();
        assert!(
            first_line.trim_start().starts_with('─'),
            "canvas=\n{canvas}"
        );
    }

    /// CC `:454-458`: a viewed agent keeps the gap, and an empty task id is
    /// no agent, by JS truthiness.
    #[test]
    fn a_viewed_agent_keeps_the_gap_in_the_brief_only_view() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let first_line = |viewing: &str| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.is_brief_only = true;
            initial.viewing_agent_task_id = Some(viewing.to_string());
            let canvas = prompt_canvas_over(&[], initial);
            canvas.lines().next().unwrap_or_default().to_string()
        };
        assert!(first_line("a").trim().is_empty(), "{:?}", first_line("a"));
        assert!(
            first_line("").trim_start().starts_with('─'),
            "{:?}",
            first_line("")
        );
    }

    /// The prompt's height counts each queued row as it lays out, inside its
    /// two-column paddingX (`QueuedMessageContext.tsx:34`, `:42`). Counted
    /// short by more than the footer's spare rows, the fixed-height prompt
    /// clips its last line.
    #[test]
    fn the_prompt_height_counts_a_queued_rows_padding() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        // Each 75-column prompt fits the 77-column input, but behind its `❯ `
        // in a padded row it wraps: ten prompts, ten rows the padding adds.
        let unqueued = last_prompt_line_with_queue(&[], false);
        let padded = last_prompt_line_with_queue(&vec!["x".repeat(75); 10], false);
        assert_eq!(padded, unqueued);
    }

    /// In a brief-only view whose prompts take the brief layout, a queued
    /// prompt is a `You` label over its text, and the height counts both.
    #[test]
    fn the_prompt_height_counts_a_queued_prompts_brief_label() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        // Entitled through `kairosActive`, apart from either other source.
        let _kairos = crate::utils::test_env::KairosActiveGuard::set(true);
        let unqueued = last_prompt_line_with_queue(&[], true);
        // Five prompts, five label rows.
        let labelled = last_prompt_line_with_queue(&vec!["short".to_string(); 5], true);
        assert_eq!(labelled, unqueued);
    }

    /// CC `PromptInputQueuedCommands.tsx:96,132`: any viewed agent — a local
    /// agent as much as a teammate — hides the leader's queue preview.
    #[test]
    fn the_queue_preview_hides_while_viewing_a_local_agent_like_official() {
        let _lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::message_queue_manager::enqueue(
            crate::utils::message_queue_manager::QueuedCommand::new(
                "queued for the leader",
                "prompt",
            ),
        );
        let render = |viewing: bool| {
            let mut initial = crate::state::app_state_store::AppState::default();
            Arc::make_mut(&mut initial.tasks).insert(
                "agent-q".to_string(),
                Arc::new(crate::tasks::types::TaskState::LocalAgent(
                    crate::tasks::local_agent_task::local_agent_task_state_for_test(
                        "agent-q", "running",
                    ),
                )),
            );
            if viewing {
                initial.viewing_agent_task_id = Some("agent-q".to_string());
            }
            let store = crate::state::store::AppStore::new(initial, None);
            element! {
                ContextProvider(value: Context::owned(
                    crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                )) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        crate::state::app_state::AppStateProvider(
                            prebuilt_store: Some(store),
                            children: crate::state::app_state::ProviderChildren::new(move || element! {
                                View(width: 80u32) {
                                    PromptInput(on_submit: move |_| {}, on_exit: move |_| {})
                                }
                            }.into_any()),
                        )
                    }
                }
            }
            .render(Some(80))
            .to_string()
        };
        let leader = render(false);
        let viewing = render(true);
        crate::utils::message_queue_manager::clear_command_queue();
        assert!(
            leader.contains("queued for the leader"),
            "canvas=\n{leader}"
        );
        assert!(
            !viewing.contains("queued for the leader"),
            "canvas=\n{viewing}"
        );
    }

    #[test]
    fn prompt_input_escape_pops_all_editable_queued_commands() {
        let _lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::message_queue_manager::enqueue(
            crate::utils::message_queue_manager::QueuedCommand::new("queued edit", "prompt"),
        );
        let text = prompt_after_events(false, vec![key(KeyCode::Esc)]);
        assert!(text.contains("❯ queued edit"), "canvas=\n{text}");
        assert!(crate::utils::message_queue_manager::get_command_queue().is_empty());
    }

    // Drive the actual PromptInput, AppState and keybinding owners. Each Vec
    // is one event batch; each batch waits for the previous one's frame.
    fn rewind_escape_after_batches(
        initial_input: &str,
        has_messages: bool,
        is_loading: bool,
        batches: Vec<Vec<TerminalEvent>>,
    ) -> (usize, String) {
        let (opened, frames) = rewind_escape_frames_after_batches(
            initial_input,
            has_messages,
            is_loading,
            batches,
            None,
        );
        (opened, frames.last().cloned().unwrap_or_default())
    }

    fn rewind_escape_frames_after_batches(
        initial_input: &str,
        has_messages: bool,
        is_loading: bool,
        batches: Vec<Vec<TerminalEvent>>,
        queued_text: Option<&str>,
    ) -> (usize, Vec<String>) {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        if let Some(text) = queued_text {
            crate::utils::message_queue_manager::enqueue(
                crate::utils::message_queue_manager::QueuedCommand::new(text, "prompt"),
            );
        }
        let opened = Arc::new(AtomicUsize::new(0));
        let opened_for_handler = Arc::clone(&opened);
        let input = initial_input.to_string();
        let messages = Arc::new(if has_messages {
            vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("previous message".into()),
            )]
        } else {
            Vec::new()
        });
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let opened = Arc::clone(&opened_for_handler);
                            element! {
                                PromptInput(
                                    initial_input: Some(input.clone()),
                                    messages: Arc::clone(&messages),
                                    is_loading: is_loading,
                                    vim_enabled_override: Some(false),
                                    on_show_message_selector: move |_| {
                                        opened.fetch_add(1, Ordering::SeqCst);
                                    },
                                    on_submit: move |_| {},
                                    on_exit: move |_| {},
                                )
                            }.into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        // Each batch is one read, sent once the previous one's frame is
        // drawn. The keys stay well inside the 800 ms double-press window
        // (product time, as CC's `useDoublePress`).
        let played = play_keys(
            app,
            (90, 24),
            batches.into_iter().map(KeyBatch::new).collect(),
        );
        let frames = played.frames.iter().map(ToString::to_string).collect();
        (opened.load(Ordering::SeqCst), frames)
    }

    #[test]
    fn prompt_rewind_escape_matches_official_empty_idle_messages_gate() {
        // CC PromptInput.tsx:2510: all three conditions belong to the
        // empty-input rewind owner, independently of TextInput's clear owner.
        for (has_messages, loading, expected) in
            [(false, false, 0), (true, true, 0), (true, false, 1)]
        {
            let (opened, _) = rewind_escape_after_batches(
                "",
                has_messages,
                loading,
                vec![vec![key(KeyCode::Esc)], vec![key(KeyCode::Esc)]],
            );
            assert_eq!(
                opened, expected,
                "messages={has_messages}, loading={loading}"
            );
        }
    }

    #[test]
    fn prompt_rewind_escape_matches_official_each_pair_in_one_batch() {
        // CC useDoublePress invokes onDoublePress synchronously for each
        // pair; REPL's callback toggles twice, so multiplicity must survive
        // the Rust HandlerMut render bridge.
        let (opened, _) = rewind_escape_after_batches(
            "",
            true,
            false,
            vec![vec![
                key(KeyCode::Esc),
                key(KeyCode::Esc),
                key(KeyCode::Esc),
                key(KeyCode::Esc),
            ]],
        );
        assert_eq!(opened, 2);
    }

    #[test]
    fn prompt_rewind_escape_matches_official_help_gate_for_entire_batch() {
        let (opened, frames) = rewind_escape_frames_after_batches(
            "",
            true,
            false,
            vec![
                vec![key(KeyCode::Char('?'))],
                vec![key(KeyCode::Esc), key(KeyCode::Esc), key(KeyCode::Esc)],
            ],
            None,
        );
        assert!(
            frames.iter().any(|frame| frame.contains("! for bash mode")),
            "help never opened: {frames:?}"
        );
        assert!(
            !frames.last().unwrap().contains("! for bash mode"),
            "help never closed: {frames:?}"
        );
        assert_eq!(
            opened, 0,
            "closing help must not reinterpret the rest of its input batch"
        );
    }

    #[test]
    fn prompt_rewind_escape_matches_official_queue_gate_for_entire_batch() {
        let (opened, _) = rewind_escape_frames_after_batches(
            "",
            true,
            false,
            vec![vec![
                key(KeyCode::Esc),
                key(KeyCode::Esc),
                key(KeyCode::Esc),
            ]],
            Some("queued edit"),
        );
        assert_eq!(
            opened, 0,
            "popping queue must not reinterpret the rest of its input batch"
        );
    }

    #[test]
    fn prompt_rewind_escape_matches_official_separate_nonempty_clear_owner() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        // The initial non-empty render is essential: CC Ink batches this
        // chunk, so PromptInput's captured input stays non-empty throughout.
        let (opened, text) = rewind_escape_after_batches(
            "x",
            true,
            false,
            vec![vec![
                key(KeyCode::Esc),
                key(KeyCode::Esc),
                key(KeyCode::Backspace),
            ]],
        );
        assert_eq!(opened, 0, "a clear must not turn into rewind: {text}");
        assert!(
            !text.contains("❯ x"),
            "the text clear must still execute: {text}"
        );
    }

    #[test]
    fn prompt_rewind_escape_matches_official_timer_survives_other_keys() {
        // useDoublePress.ts has no non-Escape reset. Editing back to empty
        // during the window does not erase the first eligible empty Escape.
        let (opened, _) = rewind_escape_after_batches(
            "",
            true,
            false,
            vec![
                vec![key(KeyCode::Esc)],
                vec![key(KeyCode::Char('x'))],
                vec![key(KeyCode::Backspace)],
                vec![key(KeyCode::Esc)],
            ],
        );
        assert_eq!(opened, 1);
    }

    #[test]
    fn prompt_rewind_escape_matches_official_bash_mode_exit_falls_through() {
        // CC PromptInput.tsx:2459-2465 changes mode but does not return.
        let (opened, _) = rewind_escape_after_batches(
            "",
            true,
            false,
            vec![
                vec![key(KeyCode::Char('!'))],
                vec![key(KeyCode::Esc)],
                vec![key(KeyCode::Esc)],
            ],
        );
        assert_eq!(opened, 1);
    }

    #[test]
    fn prompt_rewind_escape_matches_official_model_picker_child_unmount() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        // Each batch waits for the previous one's frame, so the picker really
        // mounts and unmounts; all four/five keypresses remain within the
        // 800ms double-press window.
        for additional_escape in [false, true] {
            let mut batches = vec![
                vec![key(KeyCode::Esc)],
                vec![key_with_modifiers(KeyCode::Char('p'), KeyModifiers::ALT)],
                vec![key(KeyCode::Esc)],
                vec![key(KeyCode::Esc)],
            ];
            if additional_escape {
                batches.push(vec![key(KeyCode::Esc)]);
            }
            let (opened, frames) =
                rewind_escape_frames_after_batches("x", true, false, batches, None);
            assert!(
                frames.iter().any(|frame| frame.contains("Select model")),
                "picker never mounted: {frames:?}"
            );
            let final_frame = frames.last().unwrap();
            assert!(
                !final_frame.contains("Select model"),
                "picker never closed: {frames:?}"
            );
            assert_eq!(
                final_frame.contains("❯ x"),
                !additional_escape,
                "{frames:?}"
            );
            assert_eq!(opened, 0);
        }
    }

    #[test]
    fn prompt_input_queues_external_editor_hint_when_wrapped() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _editor_guard = EnvVarGuard::set("EDITOR", "code --wait");
        let _visual_guard = EnvVarGuard::unset("VISUAL");
        let long_input = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let events = long_input
            .chars()
            .map(|ch| key(KeyCode::Char(ch)))
            .collect();
        let text = prompt_with_external_editor_after_events(events);

        assert!(
            text.contains("ctrl+g to edit in VS Code"),
            "wrapped prompt should enqueue the official external-editor hint; canvas=\n{text}"
        );
    }

    #[test]
    fn external_editor_status_mapping_keeps_auth_errors_suppressed() {
        assert_eq!(
            external_editor_api_key_status(VerificationStatus::Valid),
            ApiKeyVerificationStatus::Valid
        );
        assert_eq!(
            external_editor_api_key_status(VerificationStatus::Invalid),
            ApiKeyVerificationStatus::Invalid
        );
        assert_eq!(
            external_editor_api_key_status(VerificationStatus::Missing),
            ApiKeyVerificationStatus::Missing
        );
        assert_eq!(
            external_editor_api_key_status(VerificationStatus::Loading),
            ApiKeyVerificationStatus::Unknown
        );
        assert_eq!(
            external_editor_api_key_status(VerificationStatus::Error),
            ApiKeyVerificationStatus::Unknown
        );
    }

    #[test]
    fn prompt_help_question_mark_renders_in_prompt_footer_not_panel() {
        let text = prompt_after_events(false, vec![key(KeyCode::Char('?'))]);

        assert!(text.contains("! for bash mode"), "canvas=\n{text}");
        assert!(
            text.contains("ctrl + o for verbose output"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("? for shortcuts"), "canvas=\n{text}");
        assert!(!text.contains("Esc to close"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_help_esc_restores_normal_footer_hint() {
        let text = prompt_after_events(false, vec![key(KeyCode::Char('?')), key(KeyCode::Esc)]);

        assert!(!text.contains("! for bash mode"), "canvas=\n{text}");
        assert!(text.contains("? for shortcuts"), "canvas=\n{text}");
    }

    #[test]
    fn prompt_input_stays_visible_but_unfocused_for_active_local_command_ui() {
        let events = vec![key(KeyCode::Char('a')), key(KeyCode::Char('b'))];
        let focused = prompt_after_events(false, events.clone());
        let unfocused = prompt_after_events(true, events);

        assert!(
            focused.contains("ab"),
            "normal PromptInput should edit text; canvas=\n{focused}"
        );
        assert!(
            unfocused.contains(PROMPT_CHAR),
            "PromptInput should remain mounted for immediate local command UI; canvas=\n{unfocused}"
        );
        assert!(
            !unfocused.contains("ab"),
            "active local command UI should prevent PromptInput text editing; canvas=\n{unfocused}"
        );
    }
}
