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
use crate::components::tasks::background_tasks_dialog::BackgroundTasksDialog;
use crate::components::teams::teams_dialog::TeamsDialog;
use crate::components::thinking_toggle::ThinkingToggle;
use crate::components::vim_text_input::VimTextInput;
use crate::hooks::use_api_key_verification::VerificationStatus;
use crate::hooks::use_arrow_key_history::use_arrow_key_history;
use crate::hooks::use_double_press::use_double_press;
use crate::hooks::use_history_search::{UseHistorySearchOptions, use_history_search};
use crate::hooks::use_ide_at_mentioned::{IdeAtMentioned, use_ide_at_mentioned};
use crate::hooks::use_input_buffer::{UseInputBufferProps, UseInputBufferResult, use_input_buffer};
use crate::hooks::use_text_input::{HistoryDirection, UseTextInputOptions, use_text_input};
use crate::hooks::use_typeahead::{SuggestionKind, use_typeahead};
use crate::hooks::use_vim_input::{UseVimInputProps, use_vim_input};
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{
    use_keybinding, use_keybindings, use_register_keybinding_context,
};
use crate::state::app_state::use_app_state;
use crate::state::app_state_store::FooterItem;
use crate::tools::agent_tool::agent_color_manager::parse_agent_color_name;
use crate::types::permissions::PermissionMode;
use crate::types::text_input_types::VimMode;
use crate::utils::process_env::JsTruthy as _;
use crate::utils::prompt_editor::{EditorResult, ExternalEditorRuntime};
use crate::utils::prompt_history;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::{Theme, ThemeColorKey};
use iocraft::prelude::*;
use iocraft::string_width;
use prompt_input_footer_suggestions::SuggestionList;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptDeferredAction {
    Stash,
    ExternalEditor,
    Newline,
    Undo,
}

/// Maps to: CC `stashedPrompt` (`PromptInput.tsx:244-250`).
#[derive(Clone, Debug)]
pub struct PromptStash {
    pub text: String,
    pub cursor_offset: usize,
    pub pasted_contents: std::collections::BTreeMap<usize, input_paste::PastedContent>,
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

/// CC `PromptInput.tsx:2459` `key.ctrl && char === 'u'`.
fn is_ctrl_u(code: KeyCode, modifiers: KeyModifiers) -> bool {
    code == KeyCode::Char('u') && modifiers.contains(KeyModifiers::CONTROL)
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
    history_match_query: Option<&str>,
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
    // CC `:885-892`: a history search's match, from the cursor for the
    // query's length, while the match stands and has not failed.
    if let Some(query) = history_match_query {
        let start = value[..cursor].encode_utf16().count();
        highlights.push(shimmered_input::TextHighlight {
            start,
            end: start + query.encode_utf16().count(),
            color: Some(ThemeColorKey::Warning),
            dim_color: false,
            inverse: false,
            shimmer_color: None,
            priority: 20,
        });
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

/// Maps to: CC `PromptInput.tsx:1653-1661` `insertTextAtCursor`: the undo
/// push, then the text at the cursor as it is (no spacing, unlike
/// `insertWithSpacing`), the cursor after it.
///
/// Cometix-specific deviation: this reads the input as it is now. CC's reads
/// the render's `input` and `cursorOffset`, so the calls one paste makes in
/// a row (`usePasteHandler.ts:148-164`: each image's `onImagePaste`, then
/// `onPaste` for the other lines) each splice into the same old input and
/// the last one wins — two dragged images keep only the last pill, images
/// with text keep only the text, and the pill-less images are then pruned
/// (`:1586-1599`). Here every insertion stays.
fn insert_text_at_cursor(
    mut input: State<String>,
    mut cursor_offset: State<usize>,
    pasted_contents: State<std::collections::BTreeMap<usize, input_paste::PastedContent>>,
    input_buffer: UseInputBufferResult,
    text: &str,
) {
    input_buffer.push_to_buffer(
        input.read().clone(),
        cursor_offset.get(),
        pasted_contents.read().clone(),
    );
    let mut current = input.read().clone();
    let offset = crate::utils::cursor::clamp_cursor(&current, cursor_offset.get());
    current.insert_str(offset, text);
    cursor_offset.set(offset + text.len());
    input.set(current);
}

/// A call of the paste handler's `onPaste` / `onImagePaste` (CC `:2892`,
/// `:2900`), queued for the render body: `onTextPaste` and `onImagePaste`
/// edit the input, its undo buffer and the paste counter, which a `Send`
/// handler does not hold here.
#[derive(Clone)]
enum PendingPaste {
    Text(String),
    Image(crate::hooks::use_paste_handler::PastedImage),
}

/// Whether the text before `offset` ends with an image pill, standing in for
/// CC's `pendingSpaceAfterPillRef` (`:1576-1581`), which the next key or a
/// text paste clears: this port spaces a character typed after a pill by
/// looking at the text the same way ([`lazy_space_input_filter`]).
fn ends_with_image_pill(value: &str, offset: usize) -> bool {
    let before = &value[..crate::utils::cursor::clamp_cursor(value, offset)];
    let Some(open) = before.rfind("[Image #") else {
        return false;
    };
    before[open..].ends_with(']')
        && before[open + "[Image #".len()..before.len() - 1]
            .chars()
            .all(|ch| ch.is_ascii_digit())
}

/// Maps to: CC `lazySpaceInputFilter` (`:1643-1651`): a character typed
/// straight after an image pill gets a space before it.
fn lazy_space_input_filter(
    input: &str,
    modifiers: &KeyModifiers,
    cursor: &crate::utils::cursor::Cursor,
) -> String {
    // The keys Ink names have no input.
    let key = utils::PrintableKey {
        ctrl: modifiers.contains(KeyModifiers::CONTROL),
        meta: modifiers.intersects(KeyModifiers::ALT | KeyModifiers::META),
        ..Default::default()
    };
    if utils::is_non_space_printable(input, key)
        && ends_with_image_pill(cursor.text(), cursor.offset())
    {
        format!(" {input}")
    } else {
        input.to_string()
    }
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

/// Maps to: CC `PromptInput.tsx:3130-3158` `getInitialPasteId`: one past the
/// largest paste id the session's user messages use — their image paste ids
/// and the ids referenced in their text blocks — so pastes after
/// `--continue`/`--resume` do not reuse one. CC scans the text blocks only of
/// a message whose content is an array; a Rust message holds every content
/// as blocks, so a string-content message's references count as well, which
/// can only raise the starting id.
fn get_initial_paste_id(messages: &[crate::types::message::Message]) -> usize {
    let mut max_id = 0usize;
    for message in messages {
        let crate::types::message::Message::User(user) = message else {
            continue;
        };
        for &id in user.image_paste_ids.iter().flatten() {
            max_id = max_id.max(id as usize);
        }
        for block in &user.content {
            if let crate::types::message::UserContent::Text(text)
            | crate::types::message::UserContent::MetaText(text) = block
            {
                for reference in prompt_history::parse_references(&text.text) {
                    max_id = max_id.max(reference.id);
                }
            }
        }
    }
    max_id.saturating_add(1)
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
    /// The input, behind its mode character in bash mode
    /// (`prependModeCharacterToInput`).
    pub text: String,
    /// CC `onSubmit`'s `inputMode` (`REPL.tsx:4481`, `:4672`): a prompt may
    /// start with `!` too, as one given on the command line.
    pub input_mode: PromptInputMode,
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

/// A submission the key-time `onSubmit` body decided, for the render-time
/// prop handlers it goes to (`HandlerMut`, which a key closure cannot call).
#[derive(Clone, Debug)]
enum QueuedSubmission {
    Prompt(PromptSubmission),
    Agent(AgentSubmission),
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
    /// What the IDE mentions goes to the REPL by the first and comes back by the
    /// second to be inserted (CC `onIdeAtMentioned`): the REPL keeps it while
    /// this component is unmounted. Hosts without the REPL have neither.
    pub on_ide_at_mentioned: Option<async_channel::Sender<IdeAtMentioned>>,
    pub ide_at_mentions: Option<iocraft::hooks::State<Vec<IdeAtMentioned>>>,
    /// Maps to: CC `PromptInput.tsx:237` `messages` prop (REPL-owned), passed
    /// through `PromptInputFooter` (`:3073`) to `Notifications` for its
    /// component-local tokenUsage derivation.
    pub messages: std::sync::Arc<Vec<crate::types::message::Message>>,
    /// CC `:513-521` `nextPasteIdRef`, held by the REPL outside this
    /// component's per-submit key so it lasts as long as CC's mount (L1
    /// carrier for the per-submit key seam). `None` keeps a counter local to
    /// this mount, for hosts without the REPL.
    pub next_paste_id: Option<iocraft::hooks::Ref<Option<usize>>>,
    /// CC `useArrowKeyHistory.tsx:96` `hasShownSearchHintRef`, held by the
    /// REPL for the same reason as `next_paste_id`. `None` keeps it local to
    /// this mount.
    pub has_shown_search_hint: Option<iocraft::hooks::Ref<bool>>,
    /// The effort notification text the CC `useEffect` (`:2535-2546`) last
    /// applied, held by the REPL for the same reason as `next_paste_id`:
    /// that effect runs on CC's mount and on a change, not on every submit.
    /// `None` = not yet applied in this CC mount. `None` (the prop) keeps it
    /// local to this mount.
    pub effort_notification_applied: Option<iocraft::hooks::Ref<Option<Option<String>>>>,
    /// Maps to: CC `stashedPrompt` and `setStashedPrompt` (`:244-259`), the
    /// REPL's state: a draft stays stashed while a dialog or the transcript
    /// has this component unmounted. `None` keeps one local to this mount,
    /// for hosts without the REPL.
    pub stashed_prompt: Option<iocraft::hooks::State<Option<PromptStash>>>,
    /// Maps to: CC `submitCount` (`:260`), the REPL's.
    pub submit_count: u64,
    /// Maps to: CC `vimMode` and `setVimMode` (`:269-270`), the REPL's as
    /// well: its cancel handler leaves Escape to vim in INSERT.
    pub vim_mode: Option<iocraft::hooks::State<VimMode>>,
    /// CC `useVimInput`'s refs (vim's register, last change and half-typed
    /// command), held by the REPL for the same reason as `next_paste_id`.
    /// `None` keeps them local to this mount.
    pub vim_refs: Option<iocraft::hooks::Ref<crate::hooks::use_vim_input::VimRefs>>,
    /// Not CC props, but what `onSubmit` and `onQuery`, REPL closures there,
    /// work on. Two things this takes back into the input: the stash a slash
    /// command held back, set once the command is done, and the prompt an
    /// interrupt undid. And `queryGuard`, read at the key.
    pub held_stash: Option<iocraft::hooks::State<Option<PromptStash>>>,
    pub interrupted_prompt: Option<iocraft::hooks::State<Option<PromptInputTextUpdate>>>,
    pub query_guard: Option<Arc<crate::utils::query_guard::QueryGuard>>,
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
/// on the viewed agent (`:2379`) and type-to-exit from a footer pill
/// (`:2451`). Edits CC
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
    autocomplete_dismissed_input: iocraft::hooks::State<Option<String>>,
    help_open: iocraft::hooks::State<bool>,
) {
    cancel_on_change(app_store, help_open);
    on_input_text_replaced(text, prev_input, autocomplete_dismissed_input);
}

/// Any change to the input, typed or programmatic: a dismissed autocomplete
/// may show again (CC `useTypeahead.tsx:1150-1153`). The typeahead picks its
/// selection itself when it recomputes for the new text.
fn on_input_text_replaced(
    text: &str,
    mut prev_input: iocraft::hooks::State<String>,
    mut autocomplete_dismissed_input: iocraft::hooks::State<Option<String>>,
) {
    prev_input.set(text.to_string());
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
    let local_vim_mode = hooks.use_state(|| VimMode::Insert);
    let vim_mode = props.vim_mode.unwrap_or(local_vim_mode);
    let mut pasted_contents = hooks.use_state(std::collections::BTreeMap::new);
    // CC `:513-521` `nextPasteIdRef`: the paste id counter, seeded once from
    // the session's messages when the mount first renders and only ever
    // increased. The REPL holds it across this component's per-submit
    // remounts (`next_paste_id`); a host without one keeps it per mount.
    let local_next_paste_id = hooks.use_ref(|| Option::<usize>::None);
    let mut next_paste_id = props.next_paste_id.unwrap_or(local_next_paste_id);
    if next_paste_id.get().is_none() {
        next_paste_id.set(Some(get_initial_paste_id(&props.messages)));
    }
    let mut pending_pastes = hooks.use_state(Vec::<PendingPaste>::new);
    // CC `:1713` `useIdeAtMentioned(mcpClients, onIdeAtMentioned)`.
    let mcp_clients = use_app_state(&mut hooks, |state| state.mcp.clients.clone());
    let no_ide_at_mentioned = hooks.use_const(|| async_channel::unbounded().0);
    use_ide_at_mentioned(
        &mut hooks,
        &mcp_clients,
        props
            .on_ide_at_mentioned
            .clone()
            .unwrap_or(no_ide_at_mentioned),
    );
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
    let local_stashed_prompt = hooks.use_state(|| Option::<PromptStash>::None);
    let mut stashed_prompt = props.stashed_prompt.unwrap_or(local_stashed_prompt);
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
    let mut should_cycle_permission_mode = hooks.use_state(|| false);
    let mut should_stash = hooks.use_state(|| false);
    let mut should_open_external_editor = hooks.use_state(|| false);
    let mut should_insert_newline = hooks.use_state(|| false);
    let mut should_undo = hooks.use_state(|| false);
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
    // CC `:2554` `rows`, read by `onTextPaste`'s line budget.
    let paste_rows = hooks.use_terminal_size().1;
    // CC `nextPasteIdRef.current++` (`:1556`, `:1622`).
    // Cometix-specific deviation: an id the input already holds is skipped,
    // so a paste never replaces that content. Truncation placeholders are
    // numbered "max id + 1" (`maybe_truncate_input`, as CC's
    // `inputPaste.ts:65-67`), not from this counter, and ids come back after
    // the counter was reseeded — a queue pop or message restore after a
    // dialog unmounted PromptInput, an entry recalled from history — where
    // CC replaces the content. While the counter issued every id, it never
    // applies.
    let take_next_paste_id = move || {
        let mut next_paste_id = next_paste_id;
        let mut id = next_paste_id.get().unwrap_or(1);
        while id < usize::MAX && pasted_contents.read().contains_key(&id) {
            id += 1;
        }
        next_paste_id.set(Some(id.saturating_add(1)));
        id
    };
    // Maps to: CC `onImagePaste` (`:1546-1582`), for a pasted image path and
    // for `chat:imagePaste`'s clipboard image alike.
    let on_image_paste = move |image: crate::hooks::use_paste_handler::PastedImage| {
        let mut input_mode = input_mode;
        let mut pasted_contents = pasted_contents;
        input_mode.set(PromptInputMode::Prompt);
        let id = take_next_paste_id();
        // CC `:1562-1563`: `mediaType || 'image/png'`, `filename || 'Pasted
        // image'` — an empty string takes the default too.
        let media_type = image
            .media_type
            .truthy()
            .unwrap_or_else(|| "image/png".to_string());
        let filename = image
            .filename
            .truthy()
            .unwrap_or_else(|| "Pasted image".to_string());
        // CC `:1567-1571`: the path cached at once, the bytes stored in the
        // background.
        let stored = crate::utils::image_store::PastedImageContent {
            id: id as u64,
            media_type: Some(media_type.clone()),
            data: Some(image.base64.clone()),
        };
        crate::utils::image_store::cache_image_path(&stored);
        std::thread::spawn(move || {
            let _ = crate::utils::image_store::store_image(&stored);
        });
        let mut next = pasted_contents.read().clone();
        next.insert(
            id,
            input_paste::PastedContent::Image {
                id,
                media_type: Some(media_type),
                data: Some(image.base64),
                filename: Some(filename),
                dimensions: image.dimensions,
                source_path: image.source_path,
            },
        );
        // A pill straight after another gets the lazy space now (`:1576-1581`).
        let after_pill = ends_with_image_pill(&input.read(), cursor_offset.get());
        let text = format!(
            "{}{}",
            if after_pill { " " } else { "" },
            prompt_history::format_image_ref(id)
        );
        // `insertTextAtCursor`'s push takes the pasted contents the paste was
        // made from.
        insert_text_at_cursor(input, cursor_offset, pasted_contents, input_buffer, &text);
        pasted_contents.set(next);
    };
    // Maps to: CC `onTextPaste` (`:1601-1641`). Its first line clears
    // `pendingSpaceAfterPillRef`; this port reads the pill off the text
    // (`ends_with_image_pill`).
    let on_text_paste = move |raw_text: String| {
        let mut input_mode = input_mode;
        let mut pasted_contents = pasted_contents;
        let mut text = crate::utils::strip_ansi::strip_ansi(&raw_text)
            .replace('\r', "\n")
            .replace('\t', "    ");
        // `!cmd` pasted into an empty input enters bash mode, as typed.
        if input.read().is_empty() {
            let pasted_mode = input_modes::get_mode_from_input(&text);
            if pasted_mode != input_modes::HistoryMode::Prompt {
                input_mode.set(pasted_mode.into());
                text = input_modes::get_value_from_input(&text);
            }
        }
        let num_lines = prompt_history::get_pasted_text_ref_num_lines(&text);
        // `Math.min(rows - 10, 2)`, negative on a short terminal.
        let max_lines = (i64::from(paste_rows) - 10).min(2);
        if text.encode_utf16().count() > crate::utils::image_paste::PASTE_THRESHOLD
            || num_lines as i64 > max_lines
        {
            let id = take_next_paste_id();
            let mut next = pasted_contents.read().clone();
            next.insert(id, input_paste::PastedContent::Text { id, content: text });
            insert_text_at_cursor(
                input,
                cursor_offset,
                pasted_contents,
                input_buffer,
                &prompt_history::format_pasted_text_ref(id, num_lines),
            );
            pasted_contents.set(next);
        } else {
            insert_text_at_cursor(input, cursor_offset, pasted_contents, input_buffer, &text);
        }
    };
    let has_pending_pastes = !pending_pastes.read().is_empty();
    if has_pending_pastes {
        let pastes = std::mem::take(&mut *pending_pastes.write());
        for paste in pastes {
            match paste {
                PendingPaste::Text(text) => on_text_paste(text),
                PendingPaste::Image(image) => on_image_paste(image),
            }
        }
    }
    // Maps to: CC `onIdeAtMentioned` (`:1693-1712`): "Insert the at-mentioned
    // reference (the file and, optionally, a line range)".
    let on_ide_at_mentioned = move |at_mentioned: IdeAtMentioned| {
        use crate::utils::zod::javascript_number_to_string;
        let relative_path = crate::utils::path::node_path_relative(
            &crate::utils::cwd::get_cwd(),
            std::path::Path::new(&at_mentioned.file_path),
        );
        // A line 0 is falsy.
        let line = |line: Option<f64>| line.filter(|line| *line != 0.0);
        let mut text = match (line(at_mentioned.line_start), line(at_mentioned.line_end)) {
            (Some(start), Some(end)) if start == end => {
                format!("@{relative_path}#L{} ", javascript_number_to_string(start))
            }
            (Some(start), Some(end)) => format!(
                "@{relative_path}#L{}-{} ",
                javascript_number_to_string(start),
                javascript_number_to_string(end)
            ),
            _ => format!("@{relative_path} "),
        };
        let follows_text = {
            let input = input.read();
            input[..crate::utils::cursor::clamp_cursor(&input, cursor_offset.get())]
                .chars()
                .next_back()
                .is_some_and(|ch| !crate::utils::string_utils::is_js_whitespace(ch))
        };
        if follows_text {
            text.insert(0, ' ');
        }
        insert_text_at_cursor(input, cursor_offset, pasted_contents, input_buffer, &text);
    };
    if let Some(mut ide_at_mentions) = props.ide_at_mentions {
        let is_empty = ide_at_mentions.read().is_empty();
        if !is_empty {
            let at_mentions = std::mem::take(&mut *ide_at_mentions.write());
            for at_mentioned in at_mentions {
                on_ide_at_mentioned(at_mentioned);
            }
        }
    }
    let completed_image_paste = { clipboard_image_result.read().clone() };
    if let Some(image) = completed_image_paste {
        clipboard_image_result.set(None);
        if let Some(image) = image {
            // CC `:2099-2103` `handleImagePaste`:
            // `onImagePaste(imageData.base64, imageData.mediaType)` — no
            // filename, no dimensions.
            on_image_paste(crate::hooks::use_paste_handler::PastedImage {
                base64: image.base64,
                media_type: Some(image.media_type),
                filename: None,
                dimensions: None,
                source_path: None,
            });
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

    // CC `:1716-1725` `handleUndo`, and the `onUndo` the text input gets
    // (`:2906-2915`): only when `canUndo`.
    let handle_undo = move || {
        let mut input = input;
        let mut cursor_offset = cursor_offset;
        let mut pasted_contents = pasted_contents;
        if !input_buffer.can_undo() {
            return;
        }
        if let Some(previous_state) = input_buffer.undo() {
            input.set(previous_state.text);
            cursor_offset.set(previous_state.cursor_offset);
            pasted_contents.set(previous_state.pasted_contents);
        }
    };
    let vim_input = use_vim_input(
        &mut hooks,
        UseVimInputProps {
            mode: vim_mode,
            refs: props.vim_refs,
            on_undo: Handler::from(move |()| handle_undo()),
            on_help_toggle: Handler::from(move |()| {
                let mut help_open = help_open;
                help_open.set(!help_open.get());
            }),
        },
    );
    // In CC the text input, while it has focus, sees a key before
    // PromptInput's own handlers, and stops none. Here those come first: in
    // vim mode they let an Escape they acted on through to it, which leaves
    // INSERT or drops a half-typed command and then stops the key. Not while
    // an agent is being selected or viewed, where the text input leaves
    // Escape to the REPL.
    let escape_goes_on_to_vim = vim_enabled
        && !local_command_ui_active
        && !prompt_dialog_active
        && raw_footer_selection.is_none()
        && view_selection_mode == crate::state::app_state_store::ViewSelectionMode::None;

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
            !escape_goes_on_to_vim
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
    let mut arrow_history = use_arrow_key_history(&mut hooks, props.has_shown_search_hint);
    // CC hands `useHistorySearch` a closure over `onSubmit` (`:496-500`),
    // declared further down; the closure reads it when called. The submit
    // body is built below this hook, from values the search state decides,
    // so this slot carries the one each render builds to the search's Enter.
    let history_accept_submit: Arc<std::sync::Mutex<Option<Handler<(String, bool)>>>> =
        hooks.use_const(|| Arc::new(std::sync::Mutex::new(None)));
    let history_search = use_history_search(
        &mut hooks,
        // CC `:497-500`: `setPastedContents(entry.pastedContents)`, then
        // `onSubmit(entry.display)`.
        Handler::from({
            let slot = Arc::clone(&history_accept_submit);
            move |(display, entry_pasted_contents): (
                String,
                BTreeMap<usize, input_paste::PastedContent>,
            )| {
                let mut pasted_contents = pasted_contents;
                pasted_contents.set(entry_pasted_contents);
                let submit_body = slot.lock().expect("history accept slot").clone();
                if let Some(submit_body) = submit_body {
                    submit_body((display, false));
                }
            }
        }),
        UseHistorySearchOptions {
            input,
            cursor_offset,
            input_mode,
            pasted_contents,
            focus: !local_command_ui_active && !prompt_dialog_active,
        },
    );
    let history_search_active = history_search.is_active();
    // CC `:1238-1243`: the history search hint goes when a search starts.
    hooks.use_effect(
        {
            let mut arrow_history = arrow_history.clone();
            move || {
                if history_search_active {
                    arrow_history.dismiss_search_hint();
                }
            }
        },
        history_search_active,
    );
    // CC `:2875-2881`: while a history match stands, the text box shows its
    // value without the mode character; `input` holds the display. The text
    // input reads its value from a State, so the shown value is kept in one
    // (L1 carrier for CC's computed `value` prop). The input is not focused
    // during a search, so nothing edits it.
    let history_match_value = history_search
        .history_match
        .as_deref()
        .map(input_modes::get_value_from_input);
    let mut history_match_input = hooks.use_state(String::new);
    if let Some(value) = history_match_value.as_ref() {
        let shown_value_changed = history_match_input.read().as_str() != value.as_str();
        if shown_value_changed {
            history_match_input.set(value.clone());
        }
    }
    let text_box_value = if history_match_value.is_some() {
        history_match_input
    } else {
        input
    };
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
    let typeahead_suggestions = Arc::clone(&typeahead.suggestions);
    let typeahead_kind = typeahead.kind;
    let typeahead_file_token = typeahead.file_token.clone();
    let max_column_width = typeahead.max_column_width;
    let typeahead_argument_hint = typeahead.command_argument_hint.clone();
    let typeahead_inline_ghost_text = typeahead.inline_ghost_text.clone();
    let typeahead_dismiss = typeahead.dismiss.clone();
    let typeahead_rows_for_accept = typeahead.dismiss.clone();
    let typeahead_rows_for_events = typeahead.dismiss.clone();
    let empty_suggestions = hooks.use_const(Arc::<Vec<_>>::default);

    // Track the input text and let a dismissed autocomplete show again when
    // it changes (CC `useTypeahead.tsx:1140-1155` clears
    // `dismissedForInputRef` on every input change). The suggestion
    // selection is the typeahead's own (see `use_typeahead`).
    //
    // Typed changes already ran this in the text input's change event (the
    // `on_change` handler below, CC's `onChange`), so on a typing frame
    // `prev_input == input` and nothing here writes. This render-body diff
    // is the fallback for the programmatic edits (undo, stash, suggestion
    // accept, controlled updates, …) that set `input` without going through
    // the text input — CC's `trackAndSetInput`, which is not `onChange`.
    if prev_input.read().as_str() != input.read().as_str() {
        on_input_text_replaced(&input.read(), prev_input, autocomplete_dismissed_input);
    }

    // `useTypeahead` is the sole suggestion-state owner. Reuse its memoized
    // result for keybindings, terminal events, the submit body, and rendering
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
                            typeahead_rows_for_accept.clear_suggestions();
                            autocomplete_dismissed_input_for_accept.set(Some(value));
                        }
                        debug_assert!(!submit_action);
                    }
                    crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions => {
                        typeahead_rows_for_accept.clear_suggestions();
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
            !escape_goes_on_to_vim
        },
    );
    // Exit shell mode with the cursor at offset 0, before TextInput handles
    // the key. This is official view-local mode behavior rather than a
    // configurable application action.
    //
    // Registered after the history search, footer and autocomplete bindings:
    // a key one of them takes (Escape accepting a search, say) leaves the
    // mode alone, as CC's `useInput` never sees it.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(KeyEvent {
            code,
            kind,
            modifiers,
            ..
        }) = event.event()
        else {
            return;
        };
        if *kind == KeyEventKind::Release
            || local_command_ui_active
            || prompt_dialog_active
            || input_mode.get() != PromptInputMode::Bash
            || cursor_offset.get() != 0
        {
            return;
        }
        if matches!(code, KeyCode::Backspace | KeyCode::Delete | KeyCode::Esc)
            || is_ctrl_u(*code, *modifiers)
        {
            // CC PromptInput.tsx:2456-2463 changes mode without returning:
            // the same Escape still reaches doublePressEscFromEmpty below,
            // and every one of these keys the text input.
            input_mode.set(PromptInputMode::Prompt);
        }
    });

    // Maps to: CC `:2503-2508`: Escape takes the editable queued commands
    // back into the input, unless it closed the help (`:2490-2494`) or the
    // autocomplete, whose keybinding does not let it get here.
    let has_editable_queued_command =
        crate::utils::message_queue_manager::get_command_queue_snapshot()
            .iter()
            .any(crate::utils::message_queue_manager::is_queued_command_editable);
    let escape_takes_queue_back = has_editable_queued_command
        && prompt_actions_active
        && !help_open.get()
        && !has_suggestions;
    let vim_input_for_queue = vim_input.clone();
    hooks.use_propagated_terminal_events(move |event| {
        if !escape_takes_queue_back {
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
            if escape_goes_on_to_vim {
                vim_input_for_queue.keep_cursor();
            } else {
                event.stop_propagation();
            }
        }
    });
    // Maps to: CC `:1319-1490` `onSubmit(inputParam, isSubmittingSlashCommand)`,
    // the one body every submit path calls, run at the key as CC's is: the
    // text input's Enter (`onSubmit`), the typeahead's Enter
    // (`applyCommandSuggestion`, custom titles, `/cmd` + directory), the
    // `chat:submit` chord and a history-search match. Its input clears at the
    // key, so keys after the Enter in the same batch land in the cleared
    // input. That is what CC shows when they come in a later read: REPL
    // `onSubmit`'s clear (`REPL.tsx:4513-4521`) is a state update Ink renders
    // before the next read, while keys within one read see the render-time
    // value (`useTextInput.ts:105`). The prop handlers are render-time
    // `HandlerMut`s, so the decided submission is queued for the render.
    let mut queued_submissions = hooks.use_state(Vec::<QueuedSubmission>::new);
    let submit_body: Handler<(String, bool)> = Handler::from({
        let app_store = app_store.clone();
        let footer_items = footer_items.clone();
        let prompt_suggestion_state = prompt_suggestion_state.clone();
        let prompt_suggestion_hook = prompt_suggestion_hook.clone();
        let arrow_history = arrow_history.clone();
        let dropdown_suggestions = has_suggestions.then(|| Arc::clone(&typeahead_suggestions));
        let is_loading = props.is_loading;
        let query_guard = props.query_guard.clone();
        let commands_for_submit = Arc::clone(&commands);
        move |(input_param, is_submitting_slash_command): (String, bool)| {
            // State handles are copied before they are written.
            let mut typeahead_selected = typeahead_selected;
            let mut prev_input = prev_input;
            let mut edit_cursor_offset = edit_cursor_offset;
            let mut queued_submissions = queued_submissions;
            // `:1321`.
            let mut input_param = input_param.js_trim_end().to_string();
            // `:1323-1341`, read fresh from the store: nothing is submitted
            // while a footer pill that is still shown is selected — Ctrl+R is
            // a Global binding, so a search can start from one — or while an
            // agent is being selected, where Enter confirms the selection.
            if app_store.as_ref().is_some_and(|store| {
                let state = store.get();
                state
                    .footer_selection
                    .is_some_and(|item| footer_items.contains(&item))
                    || state.view_selection_mode.is_selecting()
            }) {
                return;
            }
            // `:1344-1346`.
            let has_images = pasted_contents
                .read()
                .values()
                .any(|content| matches!(content, input_paste::PastedContent::Image { .. }));
            // `:1348-1387`: an empty input, or the suggestion itself, takes
            // the suggestion — not with images attached, and only in the
            // leader's view.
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
                    // speculation injected; `skipReset`, as the reset would
                    // abort the speculation first.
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
                    return;
                }
                // `:1427-1442`: no submit while the suggestions dropdown
                // shows, unless it is all directories (Tab completes those)
                // or this is the typeahead's own command submit. The
                // dropdown is this render's: within one batch of keys it does
                // not see suggestions a later key would bring.
                if !is_submitting_slash_command
                    && let Some(suggestions) = dropdown_suggestions.as_ref()
                    && !suggestions.is_empty()
                    && !suggestions
                        .iter()
                        .all(|suggestion| suggestion.description == "directory")
                {
                    return;
                }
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
                    prev_input.set(String::new());
                    edit_cursor_offset.set(0);
                    queued_submissions
                        .write()
                        .push(QueuedSubmission::Agent(AgentSubmission {
                            input: input_param,
                            task,
                        }));
                    return;
                }
            }
            // `:1464-1469` (and `:1367-1380` for an accepted speculation): the
            // leader's submission. An accepted speculation's text is the
            // suggestion as it is, whatever the input mode, and its history
            // entry carries no pasted contents (`REPL.tsx:4477-4482`).
            let (text, submitted_pasted_contents) = if speculation_accept.is_some() {
                (input_param, BTreeMap::new())
            } else {
                (
                    input_modes::prepend_mode_character_to_input(&input_param, input_mode.get()),
                    pasted_contents.read().clone(),
                )
            };
            // A leading `!` turns the mode at the next render, where CC turns
            // it at the key: one typed in this same batch still says so here.
            let submitted_mode = if speculation_accept.is_some() {
                input_mode.get()
            } else {
                input_modes::get_mode_from_input(&text).into()
            };
            let submission = PromptSubmission {
                text,
                input_mode: submitted_mode,
                pasted_contents: submitted_pasted_contents,
                from_keybinding: false,
                speculation_accept,
            };
            crate::screens::repl::settle_submitted_input(
                &submission,
                is_loading,
                query_guard.as_ref().is_some_and(|guard| guard.is_active()),
                &commands_for_submit,
                crate::screens::repl::SubmittedInputState {
                    input,
                    cursor_offset,
                    pasted_contents,
                    input_mode,
                    stashed_prompt,
                    input_buffer,
                    arrow_history: arrow_history.clone(),
                },
            );
            // The cleared (or restored) input is the next edit's starting
            // point, not the submitted text.
            prev_input.set(input.read().clone());
            edit_cursor_offset.set(cursor_offset.get());
            typeahead_selected.set(0);
            queued_submissions
                .write()
                .push(QueuedSubmission::Prompt(submission));
        }
    });
    *history_accept_submit.lock().expect("history accept slot") = Some(submit_body.clone());
    // CC `:2123-2139`: `chat:submit` is registered for chord completions only
    // (`registerHandler`, not `useKeybinding`), so Enter itself stays with the
    // text input and the typeahead. Active unless a modal overlay is.
    crate::keybindings::use_keybinding::use_register_handler(
        &mut hooks,
        keybinding_runtime.clone(),
        "chat:submit",
        ContextName::Chat,
        prompt_actions_active,
        {
            let submit_body = submit_body.clone();
            move || {
                // Taken before the call: a read guard held across it would
                // block the body's own write of `input`.
                let text = input.read().clone();
                submit_body((text, false))
            }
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
    let submit_body_for_suggestion_keys = submit_body.clone();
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
    let queued_submissions_for_events = queued_submissions;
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

                if help_open.get() && matches!(code, KeyCode::Enter) {
                    // CC `:2515-2517`: Enter closes the help and is not
                    // stopped, so it still reaches the submit.
                    help_open.set(false);
                } else if help_open.get()
                    && (matches!(code, KeyCode::Backspace | KeyCode::Delete)
                        || is_ctrl_u(*code, *modifiers))
                    && cursor_offset.get() == 0
                {
                    // CC `:2456-2468`, and not stopped: the key is the text
                    // input's as well.
                    help_open.set(false);
                }

                // In vim's NORMAL mode the key is the vim input's.
                if modifiers.is_empty()
                    && matches!(code, KeyCode::Char('?'))
                    && input.read().is_empty()
                    && !(vim_enabled && vim_mode.get() == VimMode::Normal)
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
                // A submit earlier in this batch cleared the input these
                // suggestions were computed for. CC renders between reads, so
                // a second Enter there finds them cleared instead of
                // submitting the same suggestion again.
                let suggestions_current =
                    has_suggestions && queued_submissions_for_events.read().is_empty();
                let visible_suggestions: &[prompt_input_footer_suggestions::SuggestionItem] =
                    if suggestions_current {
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
                        let mut key_goes_to_text_input = false;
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
                                    typeahead_rows_for_events.clear_suggestions();
                                    autocomplete_dismissed_input_for_events
                                        .set(Some(value.clone()));
                                }
                                typeahead_selected.set(0);
                                // A custom title submits its `/resume` at once
                                // (`useTypeahead.tsx:1544-1551`,
                                // `onSubmit(newInput, true)`).
                                if submit_action && !selecting {
                                    submit_body_for_suggestion_keys((value, true));
                                }
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::SubmitSuggestion,
                            ) => {
                                // `applyCommandSuggestion(suggestion, true, …)`
                                // (`commandSuggestions.ts:503-539`) writes the
                                // command into the input first (`:526-528`),
                                // then submits it unless it takes arguments
                                // (`:536`, `onSubmit(newInput, true)`), and
                                // `clearSuggestions` follows
                                // (`useTypeahead.tsx:1537`). A submit the
                                // `onSubmit` guards turn away — an agent being
                                // selected among them — leaves the command in
                                // the input.
                                let selected_suggestion = suggestions_for_events
                                    .get(typeahead_selected.get() as usize)
                                    .cloned();
                                let command_application =
                                    selected_suggestion.as_ref().and_then(|item| {
                                        crate::utils::suggestions::command_suggestions::apply_command_suggestion(
                                            item,
                                            true,
                                            commands_for_events.as_slice(),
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
                                    .unwrap_or_else(|| current_input.clone());
                                let requires_arguments = command_application
                                    .as_ref()
                                    .is_some_and(|application| !application.should_submit)
                                    || (command_application.is_none()
                                        && selected_suggestion.as_ref().is_some_and(|suggestion| {
                                            crate::utils::suggestions::command_suggestions::command_suggestion_requires_arguments(
                                                suggestion,
                                                commands_for_events.as_slice(),
                                            )
                                        }));
                                let text = format!("{} ", text.trim_end());
                                cursor_offset.set(text.len());
                                input.set(text.clone());
                                typeahead_rows_for_events.clear_suggestions();
                                autocomplete_dismissed_input_for_events.set(Some(text.clone()));
                                typeahead_selected.set(0);
                                if !requires_arguments {
                                    submit_body_for_suggestion_keys((text, true));
                                }
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::SubmitAction,
                            ) => {
                                // `/cmd` + a directory: the suggestions only
                                // clear (`useTypeahead.tsx:1639-1646`); the
                                // submit is the text input's own Enter, which
                                // passes the all-directory dropdown check. So
                                // the key goes on to the text input, where
                                // Ctrl+Enter does nothing, as in CC.
                                typeahead_rows_for_events.clear_suggestions();
                                autocomplete_dismissed_input_for_events
                                    .set(Some(current_input.clone()));
                                typeahead_selected.set(0);
                                key_goes_to_text_input = true;
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions,
                            ) => {
                                typeahead_rows_for_events.clear_suggestions();
                                autocomplete_dismissed_input_for_events
                                    .set(Some(current_input.clone()));
                                typeahead_selected.set(0);
                            }
                            None => {}
                        }
                        if !selecting && !key_goes_to_text_input {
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
                                    typeahead_rows_for_events.clear_suggestions();
                                    autocomplete_dismissed_input_for_events.set(Some(value));
                                }
                                debug_assert!(!submit_action);
                                typeahead_selected.set(0);
                            }
                            Some(
                                crate::hooks::use_typeahead::SuggestionAcceptance::ClearSuggestions,
                            ) => {
                                typeahead_rows_for_events.clear_suggestions();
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
                    KeyCode::Up if suggestions_current && modifiers.is_empty() => {
                        let sel = typeahead_selected.get();
                        typeahead_selected.set(
                            crate::hooks::use_typeahead::handle_autocomplete_previous(
                                sel,
                                typeahead_count,
                            ),
                        );
                        event.stop_propagation();
                    }
                    KeyCode::Down if suggestions_current && modifiers.is_empty() => {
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
    // CC `:2903-2904` `showCursor`: no caret while a footer pill is selected,
    // history is searched, or the cursor sits on an image chip's start
    // (`cursorAtImageChip`, `:851-853`) — the chip's inverted highlight, cursor
    // cell included, is the cursor then.
    // Clamped like the chip's inverted highlight (`combined_highlights`), so
    // the two agree on which chip the cursor is at.
    let cursor_at_image_chip = {
        let value = input.read();
        let cursor = crate::utils::cursor::clamp_cursor(&value, cursor_offset.get());
        image_ref_positions(&value)
            .iter()
            .any(|&(start, _)| start == cursor)
    };
    let text_input_show_cursor =
        footer_item_selected.is_none() && !history_search_active && !cursor_at_image_chip;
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
            // CC `:2892`, `:2900`: `onImagePaste` and `onPaste: onTextPaste`,
            // queued for the render body (`PendingPaste`).
            on_paste: Some(Handler::from(move |text: String| {
                let mut pending_pastes = pending_pastes;
                pending_pastes.write().push(PendingPaste::Text(text));
            })),
            on_image_paste: Some(Handler::from(
                move |image: crate::hooks::use_paste_handler::PastedImage| {
                    let mut pending_pastes = pending_pastes;
                    pending_pastes.write().push(PendingPaste::Image(image));
                },
            )),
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
            // CC `onSubmit={onSubmit}`: the text input's Enter, at the key.
            on_submit: Some(Handler::from({
                let submit_body = submit_body.clone();
                move |text: String| submit_body((text, false))
            })),
            // CC's text input never consumes Escape; while an agent is being
            // selected or viewed, the REPL's `useBackgroundTaskNavigation`
            // acts on it after this input has.
            escape_event_passthrough: view_selection_mode
                != crate::state::app_state_store::ViewSelectionMode::None,
            select_navigation_passthrough: false,
            arrow_navigation_passthrough: false,
            preceding_keybinding_contexts: Vec::new(),
            input_filter: Some(lazy_space_input_filter),
            vim: vim_enabled.then(|| vim_input.clone()),
            value: text_box_value,
            cursor_offset,
            inline_ghost_text: typeahead_inline_ghost_text.clone(),
            focus: text_input_focused,
            multiline: true,
            columns: text_input_columns,
            max_visible_lines,
            // CC PromptInput passes no mask to its text input.
            mask: String::new(),
            // CC `TextInput.tsx:119` / `VimTextInput.tsx:34` over the
            // `showCursor` PromptInput hands them (`:2903-2904`).
            cursor_char: if text_input_show_cursor { " " } else { "" }.to_string(),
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
    // CC `:568` `isPasting`, set through BaseTextInput's `onIsPastingChange`
    // (`:2901`) and read by the footer (`:3071`).
    let is_pasting = text_input.is_pasting;

    // Deferred actions observe the input state after TextInput has processed
    // the same terminal-event batch. This avoids action handlers racing ahead
    // of character edits on iocraft's independent event subscriptions.
    if should_undo.get() {
        should_undo.set(false);
        handle_undo();
    }
    // Both blocks below take something back into the input from the REPL.
    // @cometix offset: not while a history search or a dialog is open, as
    // each writes back the input it opened on; CC's restore is lost there.
    let takes_input_back = !history_search_active && !prompt_dialog_active;
    // Maps to: CC `restoreMessageSync` (`REPL.tsx:4964-4999`), its input half,
    // for an interrupted prompt: `setInputValue`, the cursor going to the end
    // (`PromptInput.tsx:372-380`), `setInputMode` and `setPastedContents`. CC
    // restores at once, so what was typed before this render comes after the
    // prompt.
    let interrupted_prompt = props
        .interrupted_prompt
        .filter(|_| takes_input_back)
        .and_then(|interrupted_prompt| interrupted_prompt.read().clone());
    if let (Some(mut state), Some(prompt)) = (props.interrupted_prompt, interrupted_prompt) {
        state.set(None);
        let typed = input.read().clone();
        cursor_offset.set(prompt.text.len() + cursor_offset.get());
        input.set(prompt.text + &typed);
        if let Some(mode) = prompt.mode {
            input_mode.set(mode);
        }
        if let Some(mut contents) = prompt.pasted_contents {
            contents.extend(pasted_contents.read().clone());
            pasted_contents.set(contents);
        }
    }
    // Maps to: CC `REPL.tsx:4699-4710`, and `:4391-4399` for an immediate
    // command: the slash command that held the stash back is done, and the
    // stash returns to the input, the cursor at the end
    // (`PromptInput.tsx:372-380`: not a value set here). Done in this body,
    // where `input` has every key so far.
    // @cometix offset: CC puts the stash of the submit over whatever was
    // typed since or restored above, and drops whatever was stashed since.
    // Here only an empty input takes it, a newer stash first; otherwise what
    // was stashed stays. As in CC, a stash the user took back and sent
    // meanwhile comes back once more.
    let held_stash = props
        .held_stash
        .filter(|_| takes_input_back)
        .and_then(|held_stash| held_stash.read().clone());
    if let (Some(mut state), Some(held)) = (props.held_stash, held_stash) {
        state.set(None);
        if input.read().js_trim().is_empty() {
            let stash = stashed_prompt.read().clone().unwrap_or(held);
            cursor_offset.set(stash.text.len());
            input.set(stash.text);
            pasted_contents.set(stash.pasted_contents);
            stashed_prompt.set(None);
        }
    }
    // CC `:1791-1809` `handleStash`.
    if should_stash.get() {
        should_stash.set(false);
        if input.read().js_trim().is_empty() {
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
                pasted_contents: pasted_contents.read().clone(),
            }));
            input.set(String::new());
            cursor_offset.set(0);
            pasted_contents.set(std::collections::BTreeMap::new());
            // Track usage for /discover and stop showing hint
            if crate::utils::config::load_global_config().has_used_stash != Some(true) {
                let _ = crate::utils::config::save_global_config(|config| {
                    config.has_used_stash = Some(true);
                });
            }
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

    if should_cycle_permission_mode.get() {
        should_cycle_permission_mode.set(false);
        if !cycle_viewed_teammate_permission_mode(app_store.as_ref()) {
            (props.on_permission_mode_cycle)(());
        }
    }

    // What the `onSubmit` body decided at a key goes to the
    // prop handlers (`onAgentSubmit`, `REPL.tsx:4790-4800`; `onSubmitProp`).
    // Taken only when non-empty: a write marks the state changed, and an
    // empty take each render would keep re-rendering.
    let queued = if queued_submissions.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *queued_submissions.write())
    };
    for submission in queued {
        match submission {
            QueuedSubmission::Agent(submission) => (props.on_agent_submit)(submission),
            QueuedSubmission::Prompt(submission) => (props.on_submit)(submission),
        }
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
                let mode_at_press = input_mode.get();
                // CC's `onSetInput` (`:1223-1231`): `onChange(value)`,
                // `onModeChange(mode)`, `setPastedContents(contents)`. Of
                // CC's `onChange` (`:1148-1203`) the history path runs the
                // undo push and the cancellations; its value-dependent
                // branches — `?` toggling the help, a leading mode character
                // at the start, a tab becoming four spaces, the footer
                // selection cleared — are not ported here; on the typed path
                // they are handled elsewhere (`?` at the key, a leading `!`
                // in the render body). The queue pop above is
                // `trackAndSetInput` (`:1675`) instead.
                let mut on_set_input =
                    |value: String,
                     mode: PromptInputMode,
                     contents: BTreeMap<usize, input_paste::PastedContent>| {
                        push_on_change(
                            input_buffer,
                            &current_input,
                            cursor_before_history,
                            &pasted_before_history,
                            &value,
                        );
                        input.set(value);
                        cancel_on_change(app_store.as_ref(), help_open);
                        input_mode.set(mode);
                        pasted_contents.set(contents);
                    };
                // CC's `setCursorOffset`.
                let mut set_cursor_offset = |offset: usize| cursor_offset.set(offset);
                let at_bottom = match direction {
                    HistoryDirection::Up => {
                        arrow_history.on_history_up(
                            &current_input,
                            &pasted_before_history,
                            mode_at_press,
                            &mut on_set_input,
                            &mut set_cursor_offset,
                        );
                        false
                    }
                    HistoryDirection::Down => {
                        arrow_history.on_history_down(&mut on_set_input, &mut set_cursor_offset)
                    }
                };
                // CC `:1282-1291`: Down at the bottom of history enters the
                // footer at its first pill; entering the tasks pill marks its
                // hint seen.
                if direction == HistoryDirection::Down
                    && at_bottom
                    && let Some(&first) = footer_items.first()
                {
                    select_footer_item(Some(first));
                    if first == FooterItem::Tasks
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
                typeahead_selected.set(0);
            }
        }
    }

    // Maps to: CC's controlled `input`/`onInputChange` pair. Emit after the
    // deferred edits and the queued submissions so the parent snapshot
    // reflects this frame's final value. The parent ignores unchanged values.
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
    // The vim refs are the same child's, and it is another one with vim mode
    // off (`:2968-2976`).
    if input_child_unmounted || !vim_enabled {
        vim_input.reset();
    }

    // iocraft needs one hook sequence on every render, so the input's hooks
    // sit above the dialog returns below. CC's own last hook
    // (`PromptInput.tsx:2774`) and its render-body suggestion writes
    // (`:1515-1544`) also come before its dialog returns (`:2778-2966`), so
    // those run with a dialog open too. Some of the hooks here belong to
    // children CC does not render while a dialog shows (the Footer): their
    // subscriptions and memos are side effect free. The external-editor
    // hint's effect (`Notifications.tsx:139-163`) lives in the Footer itself,
    // so it runs only while that is mounted.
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
            submit_count: props.submit_count,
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
    // CC `:2599-2602`: the shown prompt suggestion, else the default
    // placeholder; bash mode has no placeholder of its own.
    let placeholder = if show_prompt_suggestion {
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
    // the module snapshots those rows render from (both height sites read the
    // same carrier — see prompt_input_footer.rs Footer).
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
    // text itself is the Footer's read (CC StatusLine.tsx:195); the budget
    // reads only how many rows it takes, as the Footer counts them.
    let status_line_configured = use_app_state(&mut hooks, |state| {
        crate::components::status_line::status_line_should_display(&state.settings)
    });
    let status_line_text_rows = use_app_state(&mut hooks, |state| {
        crate::components::status_line::status_line_row_count(state.status_line_text.as_deref())
    });
    let rendered_lines = text_input.rendered_lines.clone();
    let base_input_state = BaseInputState::from(&text_input);
    // CC `:723-733` `displayedValue`: a standing history match's value while
    // the search runs, otherwise the input.
    let displayed_value = match history_match_value.as_ref() {
        Some(value) if history_search_active => value.clone(),
        _ => input.read().clone(),
    };
    // Maps to: PromptInput.tsx imageRefPositions + inside-chip snap useEffect.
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
    // CC `:885`: `isSearchingHistory && historyMatch && !historyFailedMatch`.
    let history_match_query = (history_search_active
        && history_search.history_match.is_some()
        && !history_search.failed_match.get())
    .then(|| history_search.query.read().clone());
    let input_highlights = combined_highlights(
        &displayed_value,
        cursor_offset.get(),
        &slash_command_triggers,
        history_match_query.as_deref(),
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
    // Maps to: CC `PromptInput.tsx:2529-2546`: the effort level shows as a
    // notification on startup and whenever it (or the model) changes; the
    // brief-only view suppresses it, its value being the local client's.
    // The selector takes the raw slices; the text is worked out here in the
    // render body, as CC does, not on every store change.
    let (effort_value, effort_main_loop_model, effort_main_loop_model_for_session) =
        use_app_state(&mut hooks, |state| {
            (
                state.effort_value.clone(),
                state.main_loop_model.clone(),
                state.main_loop_model_for_session.clone(),
            )
        });
    let effort_notification_text = if brief_owns_gap {
        None
    } else {
        let model = crate::hooks::use_main_loop_model::use_main_loop_model(
            effort_main_loop_model.as_deref(),
            effort_main_loop_model_for_session.as_deref(),
        );
        crate::components::effort_indicator::get_effort_notification_text(
            effort_value.as_ref(),
            &model,
        )
    };
    let mut notifications_for_effort = notifications_context.clone();
    let local_effort_notification_applied = hooks.use_ref(|| Option::<Option<String>>::None);
    let mut effort_notification_applied = props
        .effort_notification_applied
        .unwrap_or(local_effort_notification_applied);
    hooks.use_effect(
        {
            let effort_notification_text = effort_notification_text.clone();
            move || {
                // A per-submit remount re-runs this effect; CC's did not run
                // again unless the text changed.
                let already_applied =
                    effort_notification_applied.read().as_ref() == Some(&effort_notification_text);
                if already_applied {
                    return;
                }
                effort_notification_applied.set(Some(effort_notification_text.clone()));
                match effort_notification_text {
                    Some(text) => notifications_for_effort.add_notification(
                        crate::context::notifications::Notification::text(
                            "effort-level",
                            text,
                            crate::context::notifications::NotificationPriority::High,
                        )
                        .with_timeout_ms(12_000),
                    ),
                    None => notifications_for_effort.remove_notification("effort-level"),
                }
            }
        },
        effort_notification_text,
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
                        .map(|entry| crate::components::history_search_dialog::TimestampedHistoryEntry::new(entry.display, entry.timestamp_ms).with_pasted_contents(entry.pasted_contents))
                        .collect(),
                ),
                on_select: move |entry: crate::utils::prompt_history::HistoryEntry| {
                    let history_mode = input_modes::get_mode_from_input(&entry.display);
                    let text = input_modes::get_value_from_input(&entry.display);
                    input_mode.set(history_mode.into());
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
                Text(content: "Save and close editor to continue...".to_string(), color: theme.inactive, italic: true)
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
                // Cometix-specific deviation: CC's switch is off by now on a
                // model that is not sent at fast speed. Here it stays on, and
                // only such a model is billed at the fast rate.
                let effective_fast_mode = is_fast_mode
                    && !was_fast_mode_disabled
                    && crate::utils::fast_mode::model_takes_fast_mode(model.as_deref());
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
        // reserved height that disagrees with the rows drawn leaves ghost
        // rows, or takes the input's own.
        prompt_input_footer_suggestions::suggestion_list_row_count(
            &render_suggestions,
            typeahead_selected.get(),
            max_column_width,
            columns,
            terminal_rows,
        )
    } else if help_open.get() {
        prompt_input_help_menu_height(usize::from(columns))
    } else {
        let suppress_hint = !input_is_empty || status_line_configured || history_search_active;
        let search_query = history_search_active.then(|| history_query.read().clone());
        // MUST be the Footer component's own computation, fed by the exact
        // prop expressions at the Footer mount below (the Footer's INSERT
        // flag, from `vim_mode` and `is_searching`, is `show_vim_insert_footer`)
        // — the old local `.max(1)` band-aid diverged
        // and, with a status line occupying the budget's first row, left the
        // tasks-pill row unbudgeted: the prompt input row collapsed.
        prompt_input_footer::footer_height_for(
            prompt_input_footer::footer_is_narrow(columns),
            if crate::components::status_line::status_line_should_render(
                input_mode.get(),
                prompt_input_footer::footer_is_short(terminal_rows),
                exit_hint.is_some(),
                is_pasting,
                status_line_configured,
            ) {
                status_line_text_rows
            } else {
                0
            },
            prompt_input_footer_left_side::left_side_row_count(
                &footer_tasks_state,
                exit_hint.is_some(),
                is_pasting,
                search_query.as_deref(),
                show_vim_insert_footer,
                input_mode.get(),
                footer_permission_mode,
                team_member_count,
                !suppress_hint && !show_vim_insert_footer,
                props.is_loading,
                footer_has_task_items,
            ),
            notification_row_count,
            status_indicator_count,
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
                        .map(|line| string_width(line).div_ceil(columns).max(1))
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
                            input_state: base_input_state,
                            value: text_box_value.to_string(),
                            cursor_offset: cursor_offset.get(),
                            focus: text_input_focused,
                            show_cursor: text_input_show_cursor,
                            placeholder: placeholder,
                            highlights: input_highlights,
                            argument_hint: typeahead_argument_hint.clone(),
                        )
                    }.into_any()
                } else {
                    element! {
                        BaseTextInput(
                            input_state: base_input_state,
                            value: text_box_value.to_string(),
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
        let banner_width = string_width(banner.text.as_str());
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
                    Text(content: "Waiting for permission…", color: theme.inactive, wrap: TextWrap::NoWrap)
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
                            // CC `:2605` `input.includes('\n')`, `:3072`.
                            is_input_wrapped: input.read().contains('\n'),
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
                            // CC `:3050` `isVimModeEnabled() ? vimMode :
                            // undefined`: the status line reports NORMAL too;
                            // the left side derives its INSERT indicator.
                            vim_mode: vim_enabled.then(|| vim_mode.get().as_official_str().to_string()),
                            mode: input_mode.get(),
                            is_pasting: is_pasting,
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
    use crate::utils::test_env::{IsolatedModelOptions, TEST_ENV_LOCK, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        crate::utils::process_runtime::initialize_test_process_runtime();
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
    /// an action PromptInput runs after its key's frame: the four deferred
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
            while !text.contains("❯\u{a0}x") {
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
        // CC `:1515-1519`: an empty suggestion is falsy and not shown.
        assert!(!show_prompt_suggestion(Some(""), true, false, false));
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
        // submits at the key; the handler gets it at the next render.
        play_keys(
            app,
            (90, 24),
            vec![
                KeyBatch::after("? for shortcuts", vec![key(KeyCode::Tab)]),
                KeyBatch::until(
                    "the input filled with the suggestion",
                    |text| {
                        text.contains("❯\u{a0}run the tests") && !text.contains("? for shortcuts")
                    },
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

    #[test]
    fn prompt_input_applies_controlled_and_cursor_insertion_revisions_once() {
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        assert!(text.contains("❯\u{a0}owner voice"), "canvas=\n{text}");
    }

    /// CC `onChange`'s pushes (`PromptInput.tsx:1148-1193`): none for `?`;
    /// at the start of the input, none for one mode character and one for a
    /// mode-prefixed value over an empty input, a longer insertion into a
    /// non-empty input falling through to the general rule; otherwise one
    /// when the value, tabs made four spaces, differs from the input.
    #[test]
    fn on_change_pushes_as_official() {
        // One more UTF-16 unit (2 → 3) is a single-character insertion,
        // where bytes (2 → 5) and characters (2 → 2) are not.
        assert!(!on_change_pushes("ab", 0, "!😀"));
    }

    #[test]
    fn slash_highlights_matches_official_validity_in_prompt_and_bash() {
        crate::utils::process_runtime::initialize_test_process_runtime();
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
                        line.find(value)
                            .map(|column| (row, string_width(&line[..column])))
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
        let highlights = combined_highlights(value, value.len(), &[5..10], None);
        let command = highlights
            .iter()
            .find(|h| h.color == Some(ThemeColorKey::Suggestion))
            .unwrap();
        assert_eq!((command.start, command.end, command.priority), (3, 8, 5));
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                shimmered_input::HighlightedInput(
                    text: "/btw".to_string(), highlights: combined_highlights("/btw", 4, &[0..4], None),
                )
            }
        }
        .render(Some(40));
        assert_eq!(
            canvas.resolved_text_style(0, 0).unwrap().color,
            Some(current_theme.color(ThemeColorKey::Warning))
        );
    }

    /// The ultrathink trigger's byte offsets become the UTF-16 indices
    /// ShimmeredInput takes: after an astral emoji and a space it starts at 3.
    #[test]
    fn prompt_highlights_place_ultrathink_in_utf16_units() {
        let rainbow: Vec<(usize, usize)> = combined_highlights("😀 ultrathink", 0, &[], None)
            .into_iter()
            .filter(|highlight| highlight.shimmer_color.is_some())
            .map(|highlight| (highlight.start, highlight.end))
            .collect();
        assert_eq!(rainbow.first(), Some(&(3, 4)));
        assert_eq!(rainbow.last(), Some(&(12, 13)));
        assert_eq!(rainbow.len(), "ultrathink".len());
    }

    #[test]
    fn prompt_input_color_only_banner_matches_official_empty_text_border() {
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        crate::utils::process_runtime::initialize_test_process_runtime();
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

    #[test]
    fn prompt_input_passes_repl_api_key_status_through_footer_matches_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let text = element!(PromptWithMissingApiKey)
            .render(Some(80))
            .to_string();

        assert!(
            text.contains("Not logged in · Run /login"),
            "canvas=\n{text}"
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

    /// CC `:454-458`: a viewed agent keeps the gap, and an empty task id is
    /// no agent, by JS truthiness.
    #[test]
    fn a_viewed_agent_keeps_the_gap_in_the_brief_only_view() {
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        crate::utils::process_runtime::initialize_test_process_runtime();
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

    /// CC `PromptInput.tsx:2456-2463`: with the cursor at offset 0, Ctrl+U
    /// and Backspace leave shell mode whatever text is there; elsewhere they
    /// only edit.
    #[test]
    fn a_kill_key_at_the_start_leaves_shell_mode_with_its_text_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        for leaving in [
            key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL),
            key(KeyCode::Backspace),
        ] {
            let (_, frames) = rewind_escape_frames_after_batches(
                "",
                false,
                false,
                vec![
                    vec![key(KeyCode::Char('!'))],
                    vec![key(KeyCode::Char('l')), key(KeyCode::Char('s'))],
                    vec![key(KeyCode::Char('x'))],
                    vec![key(KeyCode::Backspace)],
                    vec![key(KeyCode::Home)],
                    vec![leaving],
                ],
                None,
            );
            // Six keys in: the cursor is home and the mode not yet left.
            let home = frames.iter().find(|frame| frame.contains("keys=6 "));
            assert!(
                home.is_some_and(|frame| frame.contains("! for bash mode")),
                "{frames:?}"
            );
            let last = frames.last().unwrap();
            assert!(!last.contains("! for bash mode"), "{frames:?}");
            assert!(last.contains("❯\u{a0}ls"), "{frames:?}");
        }
    }

    /// The history search's Escape (`historySearch:accept`) stops there, so
    /// CC's `useInput` never sees it and shell mode stays.
    #[test]
    fn escape_that_ends_a_history_search_keeps_shell_mode_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let (_, frames) = rewind_escape_frames_after_batches(
            "",
            false,
            false,
            vec![
                vec![key(KeyCode::Char('!'))],
                vec![key(KeyCode::Char('l')), key(KeyCode::Char('s'))],
                vec![key(KeyCode::Home)],
                vec![key_with_modifiers(
                    KeyCode::Char('r'),
                    KeyModifiers::CONTROL,
                )],
                vec![key(KeyCode::Esc)],
            ],
            None,
        );
        let searching = frames.iter().find(|frame| frame.contains("keys=5 "));
        assert!(
            searching.is_some_and(|frame| frame.contains("prompts:")),
            "{frames:?}"
        );
        let last = frames.last().unwrap();
        assert!(!last.contains("prompts:"), "{frames:?}");
        assert!(last.contains("! for bash mode"), "{frames:?}");
    }

    #[test]
    fn prompt_rewind_escape_matches_official_each_pair_in_one_batch() {
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        crate::utils::process_runtime::initialize_test_process_runtime();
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
        crate::utils::process_runtime::initialize_test_process_runtime();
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
            !text.contains("❯\u{a0}x"),
            "the text clear must still execute: {text}"
        );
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
                final_frame.contains("❯\u{a0}x"),
                !additional_escape,
                "{frames:?}"
            );
            assert_eq!(opened, 0);
        }
    }

    /// `text` as key presses.
    fn typed(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|ch| key(KeyCode::Char(ch))).collect()
    }

    /// The prompt in a project holding `alpha.txt` and `beta.txt`: the frame
    /// left on screen after `batches`.
    fn prompt_in_a_project_after_batches(batches: Vec<KeyBatch>) -> String {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[("alpha.txt", ""), ("beta.txt", "")]);
        prompt_with_initial_after_batches(None, None, None, Some(false), false, batches)
    }

    /// The command list while the name is being typed; once arguments are,
    /// `@` in them lists paths, as `updateSuggestions` does
    /// (`useTypeahead.tsx:833-997`).
    #[test]
    fn an_at_path_in_a_commands_arguments_lists_the_project_files() {
        let text = prompt_in_a_project_after_batches(vec![
            KeyBatch::new(typed("/compa")),
            // Only the command list can show the whole name here.
            KeyBatch::after("/compact", typed("ct @./")),
            KeyBatch::after("beta.txt", Vec::new()),
        ]);
        assert!(text.contains("❯\u{a0}/compact @./"), "{text}");
        assert!(text.contains("alpha.txt"), "{text}");
    }

    /// @cometix offset: a directory list goes once the text has moved off it,
    /// as in 2.1.246. 2.1.88 leaves it up, and here it would come back at the
    /// next word.
    #[test]
    fn a_path_list_left_behind_does_not_return_at_the_next_word() {
        let text = prompt_in_a_project_after_batches(vec![
            KeyBatch::new(typed("@./")),
            KeyBatch::after("beta.txt", typed(" ")),
            KeyBatch::new(typed("x")),
        ]);
        assert!(text.contains("❯\u{a0}@./ x"), "{text}");
        assert!(!text.contains("beta.txt"), "{text}");
    }

    /// CC `handleTab` is done with its rows once a file is accepted
    /// (`clearSuggestions()`): typing on brings none of the old list back.
    #[test]
    fn typing_after_an_accepted_path_brings_no_old_row_back() {
        let text = prompt_in_a_project_after_batches(vec![
            KeyBatch::new(typed("@./")),
            KeyBatch::after("beta.txt", vec![key(KeyCode::Tab)]),
            KeyBatch::after("❯\u{a0}@alpha.txt", typed("x")),
        ]);
        assert!(text.contains("❯\u{a0}@alpha.txt x"), "{text}");
        assert!(!text.contains("beta.txt"), "{text}");
    }
}
