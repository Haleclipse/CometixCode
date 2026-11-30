//! Maps to: CC `components/ModelPicker.tsx`:47-368.
//!
//! Official ModelPicker owns its options (`getModelOptions`), focus, effort
//! cycling, the exit hint and the fast-mode notices, reading `fastMode` and
//! `effortValue` from AppState itself. On selection it writes only the effort
//! (user settings and `effortValue`, unless `skipSettingsWrite`) and hands
//! `(model | null, effort)` to `onSelect`; the model and `fastMode` writes
//! belong to each caller. Its `<Select>` (`:244-252`) is the port's
//! `use_select_state` + `use_select_input` (PORTING.md L1 `inline Select
//! state carrier`).

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::design_system::pane::Pane;
use crate::constants::figures::EFFORT_LOW;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::{
    ExitState, use_exit_on_ctrl_cd_with_keybindings,
};
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{KeybindingHandlers, use_keybindings};
use crate::state::app_state::use_app_state_maybe_outside_of_provider;
use crate::state::store::AppStore;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

pub(crate) const MODEL_NO_PREFERENCE: &str = "__NO_PREFERENCE__";
/// CC `maxVisible` (`:77`).
const MAX_VISIBLE: usize = 10;
const MODEL_PICKER_HEADER_TEXT: &str = "Switch between Claude models. Applies to this session and future Claude Code sessions. For other/previous model names, specify with --model.";
pub(crate) use crate::utils::fast_mode::FAST_MODE_MODEL_DISPLAY;
// Maps to: CC `components/ModelPicker.tsx:20` importing `type EffortLevel`
// from `utils/effort.js`.
pub(crate) use crate::utils::effort::ModelEffortLevel;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let mut out = text
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    out.push('…');
    out
}

fn model_option(
    label: &str,
    value: &str,
    description: &str,
    max_description_chars: usize,
) -> SelectOptionData {
    SelectOptionData {
        label: label.to_string(),
        value: value.to_string(),
        description: Some(truncate_chars(description, max_description_chars)),
        dim_description: true,
        disabled: false,
        input: None,
    }
}

/// Maps to: CC `components/ModelPicker.tsx:97-126`: `getModelOptions(isFastMode)`,
/// with the initial model appended as "Current model" when it is not listed
/// (labelled by `modelDisplayString`), and `null` values as `NO_PREFERENCE`.
pub(crate) fn model_picker_options(
    initial: Option<&str>,
    is_fast_mode: bool,
    max_description_chars: usize,
) -> Vec<SelectOptionData> {
    let mut options = crate::utils::model::model_options::get_model_options(is_fast_mode);
    if let Some(initial) = initial
        && !options
            .iter()
            .any(|option| option.value.as_deref() == Some(initial))
    {
        options.push(crate::utils::model::model_options::ModelOption {
            value: Some(initial.to_string()),
            label: crate::utils::model::model::model_display_string(Some(initial)),
            description: "Current model".to_string(),
            description_for_model: None,
        });
    }
    options
        .iter()
        .map(|option| {
            model_option(
                &option.label,
                option.value.as_deref().unwrap_or(MODEL_NO_PREFERENCE),
                &option.description,
                max_description_chars,
            )
        })
        .collect()
}

/// Maps to: CC `components/ModelPicker.tsx`:324-330 `resolveOptionModel(...)`.
fn resolve_option_model(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value == MODEL_NO_PREFERENCE {
        return Some(crate::utils::model::model::get_default_main_loop_model());
    }
    Some(crate::utils::model::model::parse_user_specified_model(
        value,
    ))
}

/// Maps to: CC `utils/effort.ts#modelSupportsEffort` as consumed by
/// `components/ModelPicker.tsx`:122-124.
pub(crate) fn model_supports_effort(value: &str) -> bool {
    resolve_option_model(value)
        .as_deref()
        .is_some_and(crate::utils::effort::model_supports_effort)
}

/// Maps to: CC `utils/effort.ts#modelSupportsMaxEffort` as consumed by
/// `components/ModelPicker.tsx`:125-127.
pub(crate) fn model_supports_max_effort(value: &str) -> bool {
    resolve_option_model(value)
        .as_deref()
        .is_some_and(crate::utils::effort::model_supports_max_effort)
}

fn model_effort_level_from_name(level: &str) -> Option<ModelEffortLevel> {
    Some(match level {
        "low" => ModelEffortLevel::Low,
        "medium" => ModelEffortLevel::Medium,
        "high" => ModelEffortLevel::High,
        "xhigh" => ModelEffortLevel::Xhigh,
        "max" => ModelEffortLevel::Max,
        _ => return None,
    })
}

fn effort_level_from_label(level: &str) -> ModelEffortLevel {
    model_effort_level_from_name(level).unwrap_or(ModelEffortLevel::High)
}

/// Maps to: CC `components/ModelPicker.tsx` initializing effort from
/// `AppState.effortValue` / `sessionEffort`.
pub(crate) fn model_effort_from_value(
    value: Option<&crate::utils::effort::EffortValue>,
) -> ModelEffortLevel {
    value
        .map(crate::utils::effort::convert_effort_value_to_level)
        .map(effort_level_from_label)
        .unwrap_or(ModelEffortLevel::High)
}

/// Maps to: CC `components/ModelPicker.tsx`:132-133
/// `getDefaultEffortLevelForOption(...)`.
pub(crate) fn default_effort_level_for_option(value: &str) -> ModelEffortLevel {
    resolve_option_model(value)
        .as_deref()
        .and_then(crate::utils::effort::get_default_effort_for_model)
        .as_ref()
        .map(crate::utils::effort::convert_effort_value_to_level)
        .map(effort_level_from_label)
        .unwrap_or(ModelEffortLevel::High)
}

pub(crate) fn displayed_effort(effort: ModelEffortLevel, focused_value: &str) -> ModelEffortLevel {
    if effort == ModelEffortLevel::Max && !model_supports_max_effort(focused_value) {
        ModelEffortLevel::High
    } else if effort == ModelEffortLevel::Xhigh && !model_supports_xhigh_effort(focused_value) {
        ModelEffortLevel::High
    } else {
        effort
    }
}

/// Maps to: CC `utils/ultracode.ts#modelSupportsXhighEffort` as consumed by
/// ModelPicker effort cycling.
pub(crate) fn model_supports_xhigh_effort(value: &str) -> bool {
    resolve_option_model(value)
        .as_deref()
        .is_some_and(crate::utils::effort::model_supports_xhigh_effort)
}

/// Maps to: CC `components/ModelPicker.tsx` `cycleEffortLevel` / `lmg`.
///
/// Official cycle starts from `getEligibleEffortLevels` (`mQe` / `AU`) and
/// then drops `max` / `xhigh` unless the focused model supports them.
pub(crate) fn cycle_effort(
    current: ModelEffortLevel,
    direction: KeyCode,
    focused_value: &str,
) -> ModelEffortLevel {
    if !model_supports_effort(focused_value) {
        return current;
    }
    let include_max = model_supports_max_effort(focused_value);
    let include_xhigh = model_supports_xhigh_effort(focused_value);
    let resolved = resolve_option_model(focused_value).unwrap_or_default();
    let levels: Vec<ModelEffortLevel> =
        crate::utils::ultracode::get_eligible_effort_levels(&resolved)
            .into_iter()
            .filter(|level| {
                (*level != "max" || include_max) && (*level != "xhigh" || include_xhigh)
            })
            .filter_map(model_effort_level_from_name)
            .collect();
    let levels = if levels.is_empty() {
        vec![
            ModelEffortLevel::Low,
            ModelEffortLevel::Medium,
            ModelEffortLevel::High,
        ]
    } else {
        levels
    };
    let normalized_current = displayed_effort(current, focused_value);
    let current_index = levels
        .iter()
        .position(|level| *level == normalized_current)
        .unwrap_or_else(|| {
            levels
                .iter()
                .position(|level| *level == ModelEffortLevel::High)
                .unwrap_or(0)
        });
    match direction {
        KeyCode::Right => levels[(current_index + 1) % levels.len()],
        KeyCode::Left => levels[(current_index + levels.len() - 1) % levels.len()],
        _ => current,
    }
}

/// Maps to: CC `components/ModelPicker.tsx` `handleSelect` selected-effort
/// gate (`hasToggledEffort && modelSupportsEffort`).
pub(crate) fn selected_picker_effort(
    effort: ModelEffortLevel,
    selected_value: &str,
    has_toggled: bool,
) -> Option<ModelEffortLevel> {
    if !has_toggled || !model_supports_effort(selected_value) {
        return None;
    }
    Some(effort)
}

/// Maps to: CC `ModelPicker`'s effort `useKeybindings` registration.
pub(crate) fn use_model_picker_effort_keybindings<Decrease, Increase>(
    hooks: &mut Hooks,
    is_active: bool,
    mut on_decrease: Decrease,
    mut on_increase: Increase,
) where
    Decrease: FnMut() + Send + 'static,
    Increase: FnMut() + Send + 'static,
{
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let handlers: KeybindingHandlers = vec![
        (
            "modelPicker:decreaseEffort".to_string(),
            Box::new(move || {
                on_decrease();
                true
            }),
        ),
        (
            "modelPicker:increaseEffort".to_string(),
            Box::new(move || {
                on_increase();
                true
            }),
        ),
    ];
    use_keybindings(
        hooks,
        runtime,
        handlers,
        ContextName::ModelPicker,
        move || is_active,
    );
}

/// Maps to: CC `components/ModelPicker.tsx:47-62` `Props`.
#[derive(Default, Props)]
pub(crate) struct ModelPickerProps<'a> {
    pub initial: Option<String>,
    /// CC `sessionModel`; the picker formats it (`:234-237`).
    pub session_model: Option<String>,
    /// CC `onSelect(model, effort)`; `None` is CC's `null` (No preference).
    pub on_select: HandlerMut<'a, (Option<String>, Option<ModelEffortLevel>)>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub is_standalone_command: bool,
    pub show_fast_mode_notice: bool,
    /// Overrides the dim header line below "Select model".
    pub header_text: Option<String>,
    /// When true, the selection writes no effort (CC: the assistant installer
    /// and the /config teammate model).
    pub skip_settings_write: bool,
}

struct ModelPickerView {
    options: Vec<SelectOptionData>,
    focused_index: usize,
    selected_value: Option<String>,
    visible_option_count: usize,
    visible_from_index: usize,
    effort: ModelEffortLevel,
    header_text: Option<String>,
    session_model: Option<String>,
    is_standalone_command: bool,
    show_fast_mode_notice: bool,
    exit_state: ExitState,
}

impl Default for ModelEffortLevel {
    fn default() -> Self {
        Self::High
    }
}

fn focused_model_label(options: &[SelectOptionData], focused_index: usize) -> Option<&str> {
    options
        .get(focused_index)
        .map(|option| option.label.as_str())
}

fn render_model_picker_content(props: &ModelPickerView, theme: Theme) -> AnyElement<'static> {
    use crate::utils::process_env::JsTruthy;
    let count = props.options.len();
    let focused_index = props.focused_index.min(count.saturating_sub(1));
    let focused_value = props
        .options
        .get(focused_index)
        .map(|option| option.value.as_str())
        .unwrap_or(MODEL_NO_PREFERENCE);
    let focused_label = focused_model_label(&props.options, focused_index);
    let hidden_count = count.saturating_sub(props.visible_option_count);
    let display_effort = displayed_effort(props.effort, focused_value);
    let focused_default_effort = default_effort_level_for_option(focused_value);
    let supports_effort = model_supports_effort(focused_value);
    let header_text = props
        .header_text
        .clone()
        .unwrap_or_else(|| MODEL_PICKER_HEADER_TEXT.to_string());
    let session_model = props
        .session_model
        .as_deref()
        .truthy()
        .map(|model| crate::utils::model::model::model_display_string(Some(model)));
    // CC `:277-294`.
    let fast_mode_line = if !crate::utils::fast_mode::is_fast_mode_enabled() {
        None
    } else if props.show_fast_mode_notice {
        Some(format!(
            "Fast mode is ON and available with {FAST_MODE_MODEL_DISPLAY} only (/fast). Switching to other models turn off fast mode."
        ))
    } else if crate::utils::fast_mode::is_fast_mode_available()
        && !crate::utils::fast_mode::is_fast_mode_cooldown()
    {
        Some(format!(
            "Use /fast to turn on Fast mode ({FAST_MODE_MODEL_DISPLAY} only)."
        ))
    } else {
        None
    };
    let exit_state = props.exit_state;
    // CC `:297-313`: `<Text dimColor italic>`.
    let footer_style = KeyboardShortcutHintStyleContext {
        dim: true,
        italic: true,
        color: None,
    };

    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Column) {
                View(margin_bottom: 1u32, flex_direction: FlexDirection::Column) {
                    Text(content: "Select model".to_string(), color: theme.remember, weight: Weight::Bold)
                    Text(content: header_text, dim: true)
                    #(session_model.map(|model| element! {
                        Text(content: format!("Currently using {model} for this session (set by plan mode). Selecting a model will undo this."), dim: true)
                    }))
                }
                View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                    Select(
                        is_disabled: false,
                        hide_indexes: false,
                        visible_option_count: props.visible_option_count,
                        options: props.options.clone(),
                        focused_index: focused_index,
                        selected_value: props.selected_value.clone(),
                        visible_from_index: props.visible_from_index,
                        layout: SelectLayout::Compact,
                    )
                    #(if hidden_count > 0 {
                        Some(element! {
                            View(padding_left: 3u32) {
                                Text(content: format!("and {hidden_count} more…"), dim: true)
                            }
                        })
                    } else {
                        None
                    })
                }
                View(margin_bottom: 1u32, flex_direction: FlexDirection::Column) {
                    // CC `:263-268`: the row is one `<Text dimColor>`, so the
                    // claude-coloured symbol and the subtle hint inherit dim
                    // (ink `squash-text-nodes.ts`).
                    #(if supports_effort {
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: display_effort.symbol().to_string(), color: theme.claude, dim: true, wrap: TextWrap::NoWrap)
                                Text(content: format!(" {} effort", display_effort.title_label()), dim: true, wrap: TextWrap::NoWrap)
                                #(if display_effort == focused_default_effort {
                                    Some(element! { Text(content: " (default) ".to_string(), dim: true, wrap: TextWrap::NoWrap) })
                                } else {
                                    Some(element! { Text(content: " ".to_string(), dim: true, wrap: TextWrap::NoWrap) })
                                })
                                Text(content: "← → to adjust".to_string(), color: theme.subtle, dim: true, wrap: TextWrap::NoWrap)
                            }
                        }.into_any()
                    } else {
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: EFFORT_LOW.to_string(), color: theme.subtle, wrap: TextWrap::NoWrap)
                                Text(content: format!(" Effort not supported{}", focused_label.map(|label| format!(" for {label}")).unwrap_or_default()), color: theme.subtle, wrap: TextWrap::NoWrap)
                            }
                        }.into_any()
                    })
                }
                #(fast_mode_line.map(|line| element! {
                    View(margin_bottom: 1u32) {
                        Text(content: line, dim: true)
                    }
                }))
            }
            #(if props.is_standalone_command {
                Some(element! {
                    ContextProvider(value: Context::owned(footer_style)) {
                        #(if exit_state.pending {
                            element! {
                                Text(
                                    content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("Ctrl-C")),
                                    dim: true,
                                    italic: true,
                                )
                            }.into_any()
                        } else {
                            element! {
                                Byline {
                                    KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "confirm".to_string())
                                    ConfigurableShortcutHint(
                                        action: "select:cancel".to_string(),
                                        context: "Select".to_string(),
                                        fallback: "Esc".to_string(),
                                        description: "exit".to_string(),
                                    )
                                }
                            }.into_any()
                        })
                    }
                })
            } else {
                None
            })
        }
    }
    .into_any()
}

/// Maps to: CC `components/ModelPicker.tsx`:65-322 `ModelPicker(...)`.
#[component]
pub(crate) fn ModelPicker<'a>(
    props: &mut ModelPickerProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks
        .try_use_context::<Theme>()
        .map(|theme| *theme)
        .unwrap_or_else(|| *crate::utils::theme::current());
    let app_store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    // CC `:84-86`.
    let is_fast_mode = use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
        crate::utils::fast_mode::is_fast_mode_enabled() && state.fast_mode
    })
    .unwrap_or(false);
    // CC `:89`.
    let effort_value =
        use_app_state_maybe_outside_of_provider(&mut hooks, |state| state.effort_value.clone())
            .flatten();

    // CC `:97-134`.
    let (columns, _) = hooks.use_terminal_size();
    let max_description_chars = usize::from(columns).saturating_sub(10).max(1);
    // CC memoizes the list on `[isFastMode]` and `[modelOptions, initial]`
    // (`:97-118`), so it stays fixed while the picker is open; the width is
    // the port's description truncation.
    let initial = props.initial.clone();
    let options = hooks.use_memo(
        move || model_picker_options(initial.as_deref(), is_fast_mode, max_description_chars),
        (props.initial.clone(), is_fast_mode, max_description_chars),
    );
    let initial_value = props
        .initial
        .clone()
        .unwrap_or_else(|| MODEL_NO_PREFERENCE.to_string());
    let initial_focus_value = if options.iter().any(|option| option.value == initial_value) {
        Some(initial_value.clone())
    } else {
        options.first().map(|option| option.value.clone())
    };
    let visible_count = MAX_VISIBLE.min(options.len());

    // CC `:88-95`: the effort starts from `effortValue`; without one, the
    // Select's first `onFocus` (for the default focus) sets the focused
    // option's default, which this initial value already is.
    let initial_effort = match effort_value.as_ref() {
        Some(value) => model_effort_from_value(Some(value)),
        None => default_effort_level_for_option(initial_focus_value.as_deref().unwrap_or("")),
    };
    let mut effort = hooks.use_state(|| initial_effort);
    let has_toggled_effort = hooks.use_state(|| false);

    // CC `:244-252` `<Select>` (PORTING.md L1 `inline Select state carrier`;
    // the picker is the Select's dedicated host, so it calls the hooks).
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(visible_count),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: Some(initial_value),
            focus_value: initial_focus_value,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );

    // CC `:76`.
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);

    // CC `:164-177` `handleCycleEffort`, bound at `:179-185`.
    let handle_cycle_effort = move |direction: KeyCode| {
        let (mut effort, mut has_toggled_effort) = (effort, has_toggled_effort);
        let focused = state.focused_value().unwrap_or_default();
        if !model_supports_effort(&focused) {
            return;
        }
        effort.set(cycle_effort(effort.get(), direction, &focused));
        has_toggled_effort.set(true);
    };
    use_model_picker_effort_keybindings(
        &mut hooks,
        true,
        move || handle_cycle_effort(KeyCode::Left),
        move || handle_cycle_effort(KeyCode::Right),
    );

    // CC `:153-162` `handleFocus` (Select also fires it for the default focus,
    // `use-select-navigation.ts:614-618`).
    if let Some(value) = state.navigation.take_focus_change()
        && !has_toggled_effort.get()
        && effort_value.is_none()
    {
        effort.set(default_effort_level_for_option(&value));
    }

    // CC `:187-221` `handleSelect`.
    if let Some(value) = events.take_accepted() {
        crate::services::analytics::log_event(
            "tengu_model_command_menu_effort",
            serde_json::json!({"effort": effort.get().label()}),
        );
        if !props.skip_settings_write {
            // Prior comes from userSettings on disk, not merged settings and
            // not AppState.effortValue (CC `:193-197`).
            let picked = crate::utils::effort::EffortValue::Named(effort.get().label().to_string());
            let model_default = crate::utils::effort::EffortValue::Named(
                default_effort_level_for_option(&value).label().to_string(),
            );
            let prior_persisted = crate::utils::settings::get_settings_for_source(
                crate::utils::settings::SettingSource::User,
            )
            .and_then(|settings| settings.effort_level);
            let effort_level = crate::utils::effort::resolve_picker_effort_persistence(
                Some(&picked),
                &model_default,
                prior_persisted.as_deref(),
                has_toggled_effort.get(),
            );
            // @cometix: persists `max` as a production effortLevel (CC
            // 2.1.88: ant-only), in `to_persistable_effort`.
            if let Some(persistable) =
                crate::utils::effort::to_persistable_effort(effort_level.as_ref())
            {
                let _ = crate::utils::settings::update_settings_for_source(
                    crate::utils::settings::SettingSource::User,
                    &serde_json::Map::from_iter([(
                        "effortLevel".to_string(),
                        serde_json::Value::String(persistable),
                    )]),
                );
            }
            if let Some(store) = app_store.as_ref() {
                // Cross-version (ultracode, not in CC 2.1.88): an explicit
                // picker adjustment exits ultracode like an explicit
                // `/effort <level>`.
                let explicit_effort = has_toggled_effort.get() && model_supports_effort(&value);
                if explicit_effort {
                    crate::utils::ultracode::unpin_launch_effort();
                }
                store.replace_with(|state| {
                    state.effort_value = effort_level;
                    if explicit_effort {
                        state.ultracode = false;
                    }
                });
            }
        }
        let selected_effort =
            selected_picker_effort(effort.get(), &value, has_toggled_effort.get());
        let model = (value != MODEL_NO_PREFERENCE).then_some(value);
        (props.on_select)((model, selected_effort));
    }
    if events.take_cancelled() {
        (props.on_cancel)(());
    }

    let navigation = state.navigation.snapshot();
    let content = render_model_picker_content(
        &ModelPickerView {
            options,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
            effort: effort.get(),
            header_text: props.header_text.clone(),
            session_model: props.session_model.clone(),
            is_standalone_command: props.is_standalone_command,
            show_fast_mode_notice: props.show_fast_mode_notice,
            exit_state,
        },
        theme,
    );

    if props.is_standalone_command {
        element! {
            Pane(color: theme.permission) {
                #(content)
            }
        }
        .into_any()
    } else {
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::effort::EffortValue;
    use crate::utils::test_env::{EnvVarGuard, IsolatedModelOptions};
    use crate::utils::theme;
    use futures::StreamExt;

    type Selection = (Option<String>, Option<ModelEffortLevel>);

    /// What [`drive_picker`] runs to.
    enum End {
        /// The first onSelect.
        Select,
        /// A frame showing this text.
        Frame(&'static str),
    }

    fn render_picker(props: ModelPickerProps) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ModelPicker(
                    initial: props.initial,
                    session_model: props.session_model,
                    is_standalone_command: props.is_standalone_command,
                    show_fast_mode_notice: props.show_fast_mode_notice,
                    header_text: props.header_text,
                    skip_settings_write: props.skip_settings_write,
                )
            }
        }
        .render(Some(120))
        .to_string()
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// The footer, drawn once the picker has its terminal width.
    const READY: &str = "Enter to confirm";

    /// Mounts the picker over `store`, focused on `initial`, and plays
    /// `steps`, each key sent once a frame shows its needle; runs to `end`.
    /// Returns every onSelect received by then and the last frame.
    fn drive_picker(
        store: AppStore,
        initial: Option<&str>,
        steps: Vec<(&'static str, TerminalEvent)>,
        end: End,
    ) -> (Vec<Selection>, String) {
        use futures::future::{Either, select};
        let (select_tx, select_rx) = async_channel::unbounded::<Selection>();
        let (keys, key_events) = async_channel::unbounded();
        let runtime = KeybindingRuntime::with_default_bindings();
        let initial = initial.map(str::to_string);
        futures::executor::block_on(async move {
            let mut app = element! {
                ContextProvider(value: Context::owned(runtime)) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        crate::state::app_state::AppStateProvider(
                            prebuilt_store: Some(store),
                            children: crate::state::app_state::ProviderChildren::new(move || {
                                let select_tx = select_tx.clone();
                                element! {
                                    ModelPicker(
                                        initial: initial.clone(),
                                        is_standalone_command: true,
                                        on_select: move |selection: Selection| {
                                            select_tx.try_send(selection).expect("select channel open");
                                        },
                                    )
                                }
                                .into_any()
                            }),
                        )
                    }
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(key_events).with_size(110, 32),
            ));
            let mut text = String::new();
            for (needle, event) in steps {
                if !text.contains(needle) {
                    eprintln!("model picker: waiting for a frame showing {needle:?}");
                }
                while !text.contains(needle) {
                    text = render_loop
                        .next()
                        .await
                        .expect("the picker ended")
                        .to_string();
                }
                keys.try_send(event).expect("event channel open");
            }
            let mut selections = Vec::new();
            match end {
                End::Select => {
                    eprintln!("model picker: waiting for onSelect");
                    loop {
                        match select(render_loop.next(), Box::pin(select_rx.recv())).await {
                            Either::Right((first, _)) => {
                                selections.push(first.expect("select channel open"));
                                break;
                            }
                            Either::Left((None, _)) => panic!("the picker ended without onSelect"),
                            Either::Left((Some(next), _)) => text = next.to_string(),
                        }
                    }
                }
                End::Frame(needle) => {
                    eprintln!("model picker: waiting for a frame showing {needle:?}");
                    while !text.contains(needle) {
                        text = render_loop
                            .next()
                            .await
                            .expect("the picker ended")
                            .to_string();
                    }
                }
            }
            selections.extend(std::iter::from_fn(|| select_rx.try_recv().ok()));
            (selections, text)
        })
    }

    /// Fast mode on Opus, with a plan-mode session override and ultracode on.
    fn fast_opus_store() -> AppStore {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.main_loop_model = Some("opus".to_string());
        initial.main_loop_model_for_session = Some("opusplan".to_string());
        initial.fast_mode = true;
        initial.ultracode = true;
        AppStore::new(initial, None)
    }

    /// CC `ModelPicker.tsx:187-221`: the picker writes only the effort, then
    /// hands `(null, effort)` to `onSelect` for No preference; the model, the
    /// session override and `fastMode` are the caller's (`model.tsx:69-88`).
    #[test]
    fn picker_selection_writes_only_the_effort_like_official() {
        let _isolated = IsolatedModelOptions::locked();
        let store = fast_opus_store();
        let (selections, _) = drive_picker(
            store.clone(),
            None,
            vec![(READY, key(KeyCode::Enter))],
            End::Select,
        );
        assert_eq!(selections, vec![(None, None)]);
        let state = store.get();
        assert_eq!(state.main_loop_model.as_deref(), Some("opus"));
        assert_eq!(
            state.main_loop_model_for_session.as_deref(),
            Some("opusplan")
        );
        assert!(state.fast_mode);
        assert_eq!(state.effort_value, None);
        assert!(state.ultracode);
    }

    /// CC `:164-177` then `:187-221`: an adjusted effort on Opus 4.6 (which
    /// supports max, `utils/effort.ts:53-65`) is written to the user settings
    /// and `effortValue`, and passed to `onSelect`. Cross-version: an explicit
    /// adjustment also exits ultracode.
    #[test]
    fn picker_writes_an_adjusted_effort_like_official() {
        let (isolated, _lock) = IsolatedModelOptions::locked();
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let store = fast_opus_store();
        let (selections, _) = drive_picker(
            store.clone(),
            Some("opus[1m]"),
            vec![
                (READY, key(KeyCode::Right)),
                (" Max effort", key(KeyCode::Enter)),
            ],
            End::Select,
        );
        assert_eq!(
            selections,
            vec![(Some("opus[1m]".to_string()), Some(ModelEffortLevel::Max))]
        );
        let state = store.get();
        assert_eq!(
            state.effort_value,
            Some(EffortValue::Named("max".to_string()))
        );
        assert!(!state.ultracode);
        assert_eq!(state.main_loop_model.as_deref(), Some("opus"));
        assert!(state.fast_mode);
        let settings: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(isolated.config_dir().join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(settings, serde_json::json!({"effortLevel": "max"}));
    }

    /// CC `:76` and `:299-301`: the first exit key shows the double-press
    /// hint in the footer.
    #[test]
    fn picker_shows_the_exit_hint_like_official() {
        let _isolated = IsolatedModelOptions::locked();
        let mut ctrl_d = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('d'));
        ctrl_d.modifiers = KeyModifiers::CONTROL;
        let (selections, text) = drive_picker(
            fast_opus_store(),
            None,
            vec![(READY, TerminalEvent::Key(ctrl_d))],
            End::Frame("again to exit"),
        );
        assert!(selections.is_empty());
        assert!(
            text.contains("Press Ctrl-D again to exit"),
            "canvas=\n{text}"
        );
    }

    /// CC `:105-118`: an initial model missing from `getModelOptions` is
    /// appended as "Current model", labelled by `modelDisplayString`, which
    /// for a full ID is the ID itself (`model.ts:565-566`).
    #[test]
    fn picker_appends_the_initial_model_like_official() {
        let _isolated = IsolatedModelOptions::locked();
        let model = "claude-sonnet-4-5-20250929";
        let options = model_picker_options(Some(model), false, 120);
        assert_eq!(
            options.last(),
            Some(&SelectOptionData {
                label: model.to_string(),
                value: model.to_string(),
                description: Some("Current model".to_string()),
                dim_description: true,
                ..SelectOptionData::default()
            })
        );
        assert_eq!(
            model_picker_options(None, false, 120)[0].value,
            MODEL_NO_PREFERENCE
        );
        let text = render_picker(ModelPickerProps {
            initial: Some(model.to_string()),
            ..ModelPickerProps::default()
        });
        assert!(text.contains("Current model"), "canvas=\n{text}");
    }

    /// The cycle and support checks over the port's effort table, which is
    /// cross-version (ultracode): Sonnet 4.6 supports max and xhigh exists,
    /// where CC 2.1.88 has only Opus 4.6 supporting max (`utils/effort.ts:53-65`)
    /// and no xhigh (`:12-17`).
    #[test]
    fn model_picker_effort_cycle_follows_the_ported_effort_table() {
        let _isolated = IsolatedModelOptions::locked();

        assert_eq!(
            cycle_effort(ModelEffortLevel::High, KeyCode::Right, "opus"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            cycle_effort(ModelEffortLevel::Xhigh, KeyCode::Right, "opus"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            cycle_effort(ModelEffortLevel::High, KeyCode::Right, "sonnet"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            cycle_effort(ModelEffortLevel::Xhigh, KeyCode::Right, "sonnet"),
            ModelEffortLevel::Max
        );
        assert_eq!(
            displayed_effort(ModelEffortLevel::Max, "sonnet"),
            ModelEffortLevel::Max
        );
        assert!(model_supports_effort(MODEL_NO_PREFERENCE));
        assert!(model_supports_effort("sonnet"));
        assert!(model_supports_effort("opus"));
        assert!(!model_supports_effort("haiku"));
        assert!(model_supports_max_effort("opus"));
        assert!(model_supports_max_effort("sonnet"));
        assert!(!model_supports_max_effort("haiku"));
        assert_eq!(
            selected_picker_effort(ModelEffortLevel::Max, "sonnet", true),
            Some(ModelEffortLevel::Max)
        );
        assert_eq!(
            selected_picker_effort(ModelEffortLevel::Max, "sonnet", false),
            None
        );
    }

    #[test]
    fn model_picker_renders_unsupported_effort_for_haiku_like_official() {
        let _isolated = IsolatedModelOptions::locked();

        let text = render_picker(ModelPickerProps {
            initial: Some("haiku".to_string()),
            ..ModelPickerProps::default()
        });

        assert!(
            text.contains("Effort not supported for Haiku"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("High effort"),
            "Haiku should not show adjustable effort; canvas=\n{text}"
        );
    }

    #[test]
    fn model_picker_renders_official_header_select_effort_and_footer() {
        let _isolated = IsolatedModelOptions::locked();
        let text = render_picker(ModelPickerProps {
            is_standalone_command: true,
            ..ModelPickerProps::default()
        });
        assert!(text.contains("Select model"), "canvas=\n{text}");
        assert!(
            text.contains("Switch between Claude models."),
            "canvas=\n{text}"
        );
        assert!(text.contains("specify with --model."), "canvas=\n{text}");
        assert!(text.contains("Default (recommended)"), "canvas=\n{text}");
        assert!(text.contains("Haiku 4.5 · Fastest"), "canvas=\n{text}");
        assert!(text.contains("● High effort (default)"), "canvas=\n{text}");
        assert!(text.contains("← → to adjust"), "canvas=\n{text}");
        assert_eq!(ModelEffortLevel::Xhigh.symbol(), "◉");
        assert_eq!(ModelEffortLevel::Xhigh.title_label(), "xHigh");
        assert_eq!(ModelEffortLevel::Max.symbol(), "◈");
        assert_eq!(ModelEffortLevel::Max.title_label(), "Max");
        assert!(
            text.contains("Enter to confirm · Esc to exit"),
            "canvas=\n{text}"
        );
        // CC `:286-292`: fast mode is available and not cooling down, and the
        // ON notice is not requested.
        assert!(
            text.contains("Use /fast to turn on Fast mode (Opus 4.6 only)."),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn model_picker_renders_plan_mode_and_fast_mode_notices() {
        let _isolated = IsolatedModelOptions::locked();
        let text = render_picker(ModelPickerProps {
            session_model: Some("opus".to_string()),
            show_fast_mode_notice: true,
            ..ModelPickerProps::default()
        });
        // CC `:234-237`: `modelDisplayString(sessionModel)`.
        assert!(
            text.contains("Currently using opus (claude-opus-4-6) for this session"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Fast mode is ON and available with Opus 4.6 only (/fast)."),
            "canvas=\n{text}"
        );
    }
}
