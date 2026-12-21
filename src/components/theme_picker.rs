//! Maps to: CC `components/ThemePicker.tsx`.
//!
//! Like CC's, the picker owns its keys (a Select), previews each focused
//! option for the whole app through the root ThemeProvider, saves on Enter,
//! cancels the preview on Esc, and toggles syntax highlighting (Ctrl+T in its
//! own keybinding context). Callers hand in `on_theme_select` / `on_cancel`.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::design_system::theme_provider::{use_theme, use_theme_setting};
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderBackground, ToolRenderLine, ToolRenderTone,
};
use crate::components::structured_diff;
use crate::components::structured_diff::color_diff::{
    get_syntax_theme, syntax_highlighting_disabled_by_env,
};
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::{
    ExitHandler, use_exit_on_ctrl_cd_with_keybindings,
};
use crate::keybindings::types::ContextName;
use crate::types::message::StructuredDiffHunk;
use crate::utils::theme::{THEME_PICKER_ORDER, Theme, ThemeName, ThemeSetting};
use iocraft::{Color, prelude::*};

/// Maps to: CC `ThemePicker.tsx:28-38` `ThemePickerProps`.
#[derive(Default, Props)]
pub struct ThemePickerProps<'a> {
    /// CC `onThemeSelect(setting)`, after the preview is saved.
    pub on_theme_select: HandlerMut<'a, ThemeSetting>,
    pub show_intro_text: bool,
    /// CC `helpText = ''`.
    pub help_text: String,
    pub show_help_text_below: bool,
    pub hide_esc_to_cancel: bool,
    /// CC `skipExitHandling`: the caller already owns Ctrl+C/Ctrl+D, and Esc
    /// calls `on_cancel` instead of shutting down.
    pub skip_exit_handling: bool,
    /// CC `onCancel?`, after the preview is cancelled.
    pub on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `ThemePicker.tsx:90-112` `themeOptions`. The Auto option sits
/// behind `feature('AUTO_THEME')`, off until its terminal watcher is ported.
pub fn theme_picker_options(auto_theme_enabled: bool) -> Vec<SelectOptionData> {
    let mut options = Vec::new();
    if auto_theme_enabled {
        options.push(SelectOptionData {
            label: "Auto (match terminal)".to_string(),
            value: "auto".to_string(),
            ..SelectOptionData::default()
        });
    }
    options.extend(
        THEME_PICKER_ORDER
            .iter()
            .map(|theme_name| SelectOptionData {
                label: theme_name.display_label().to_string(),
                value: theme_name.setting_value().to_string(),
                ..SelectOptionData::default()
            }),
    );
    options
}

/// Maps to: CC `ThemePicker.tsx:184-193` — the line under the preview, with
/// the toggle's shortcut as `useShortcutDisplay` resolves it. CC's fourth
/// branch (no syntax theme while the colour module is unavailable for another
/// reason) has no counterpart: the port's highlighter is always built in.
pub fn theme_picker_syntax_footer(
    active_theme_name: ThemeName,
    syntax_highlighting_disabled: bool,
    syntax_disabled_env_value: Option<&str>,
    shortcut: &str,
) -> String {
    if let Some(value) = syntax_disabled_env_value {
        return format!("Syntax highlighting disabled (via CLAUDE_CODE_SYNTAX_HIGHLIGHT={value})");
    }
    if syntax_highlighting_disabled {
        return format!("Syntax highlighting disabled ({shortcut} to enable)");
    }

    let syntax_theme = get_syntax_theme(active_theme_name.setting_value());
    if let Some(source) = syntax_theme.source {
        format!(
            "Syntax theme: {} (from {source}) ({shortcut} to disable)",
            syntax_theme.theme
        )
    } else {
        format!(
            "Syntax theme: {} ({shortcut} to disable)",
            syntax_theme.theme
        )
    }
}

fn theme_picker_demo_diff_lines(
    width: usize,
    theme_name: ThemeName,
    syntax_highlighting_enabled: bool,
) -> Vec<ToolRenderLine> {
    let hunk = StructuredDiffHunk {
        old_start: 1,
        new_start: 1,
        old_lines: 3,
        new_lines: 3,
        lines: vec![
            " function greet() {".to_string(),
            "-  console.log(\"Hello, World!\");".to_string(),
            "+  console.log(\"Hello, Claude!\");".to_string(),
            " }".to_string(),
        ],
    };

    if syntax_highlighting_enabled {
        structured_diff::render_hunks_with_syntax(
            &[hunk],
            false,
            width.max(1),
            // CC :178-180: `filePath` only picks the language (no header
            // row), and `firstLine` is null.
            structured_diff::SyntaxHighlightOptions {
                file_path: Some("demo.js".to_string()),
                first_line: None,
                theme: get_syntax_theme(theme_name.setting_value()).highlight_theme(),
                theme_name,
                prefix_content: None,
            },
        )
    } else {
        structured_diff::render_hunks(&[hunk], false, width.max(1))
    }
}

fn tool_background_color(theme: Theme, background: ToolRenderBackground) -> Color {
    background.resolve(&theme)
}

fn tool_tone_color(theme: Theme, tone: ToolRenderTone) -> Option<Color> {
    match tone {
        ToolRenderTone::Normal => None,
        ToolRenderTone::Success => Some(theme.success),
        ToolRenderTone::Warning => Some(theme.warning),
        ToolRenderTone::Error => Some(theme.error),
        ToolRenderTone::Inactive => Some(theme.inactive),
        ToolRenderTone::Text => Some(theme.text),
    }
}

/// Maps to: CC `ThemePicker.tsx:40-229` `ThemePicker`.
#[component]
pub fn ThemePicker<'a>(
    props: &mut ThemePickerProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC :49-51 — the resolved theme (a preview included), the saved setting
    // and the width. The palette is the provider's, so a preview repaints the
    // whole app, this picker with it.
    let palette = *hooks.use_context::<Theme>();
    let (theme, theme_control) = use_theme(&hooks);
    let theme_setting = use_theme_setting(&hooks);
    let (columns, _) = hooks.use_terminal_size();
    // CC :52-54 `getColorModuleUnavailableReason() === 'env'`.
    let syntax_disabled_env_value = syntax_highlighting_disabled_by_env();
    // CC :56-58.
    let syntax_highlighting_disabled =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.settings.syntax_highlighting_disabled
        })
        .unwrap_or(false);
    let store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC :61 — ThemePicker bindings take precedence over Global ones (ctrl+t
    // is also `app:toggleTodos`).
    crate::keybindings::use_keybinding::use_register_keybinding_context(
        &mut hooks,
        runtime.clone(),
        ContextName::ThemePicker,
        true,
    );
    // CC :63-67 `useShortcutDisplay`.
    let syntax_toggle_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "theme:toggleSyntaxHighlighting",
        ContextName::ThemePicker,
        "ctrl+t",
    );
    // CC :69-84.
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "theme:toggleSyntaxHighlighting",
        ContextName::ThemePicker,
        || true,
        {
            let color_module_unavailable = syntax_disabled_env_value.is_some();
            move || {
                if !color_module_unavailable {
                    let new_value = !syntax_highlighting_disabled;
                    let _ = crate::utils::settings::update_settings_for_source(
                        crate::utils::settings::SettingSource::User,
                        &serde_json::Map::from_iter([(
                            "syntaxHighlightingDisabled".to_string(),
                            serde_json::Value::Bool(new_value),
                        )]),
                    );
                    if let Some(store) = store.as_ref() {
                        store.replace_with(|state| {
                            std::sync::Arc::make_mut(&mut state.settings)
                                .syntax_highlighting_disabled = Some(new_value);
                        });
                    }
                }
                true
            }
        },
    );
    // CC :85-88: the picker always takes Ctrl+C/Ctrl+D; under
    // `skipExitHandling` its exit is a no-op. Whether a caller's own exit
    // hook sees the keys first is listener order: Settings (/config) and
    // Onboarding register theirs ahead of the picker (the port places them in
    // leading siblings), while /theme has no other owner — the prompt is
    // unmounted and REPL's cancel is idle — so there the second press does
    // nothing, as in CC.
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(
        &mut hooks,
        props
            .skip_exit_handling
            .then(|| std::sync::Arc::new(|| {}) as ExitHandler),
        true,
    );
    let mut app = hooks.use_app();

    // CC :130-153 `<Select>`.
    let options = theme_picker_options(false);
    let setting_value = theme_setting.setting_value().to_string();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(options.len()),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: Some(setting_value.clone()),
            focus_value: Some(setting_value),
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
    // CC :132-134 `onFocus` — Select also fires it for the default focus.
    if let Some(value) = state.navigation.take_focus_change() {
        if let Some(setting) = ThemeSetting::from_setting_value(&value) {
            theme_control.set_preview_theme(setting);
        }
    }
    // CC :135-138 `onChange`.
    if let Some(value) = events.take_accepted() {
        theme_control.save_preview();
        if let Some(setting) = ThemeSetting::from_setting_value(&value) {
            (props.on_theme_select)(setting);
        }
    }
    // CC :139-149 `onCancel`.
    if events.take_cancelled() {
        theme_control.cancel_preview();
        if props.skip_exit_handling {
            (props.on_cancel)(());
        } else {
            // CC `gracefulShutdown(0)`.
            app.exit();
        }
    }

    let navigation = state.navigation.snapshot();
    let focused_index = navigation.focused_index().unwrap_or(0);
    let syntax_footer = theme_picker_syntax_footer(
        theme,
        syntax_highlighting_disabled,
        syntax_disabled_env_value.as_deref(),
        &syntax_toggle_shortcut,
    );
    // CC :181: the preview spans the terminal width.
    let diff_lines = theme_picker_demo_diff_lines(
        usize::from(columns),
        theme,
        syntax_disabled_env_value.is_none() && !syntax_highlighting_disabled,
    );
    let help_text = props.help_text.clone();

    // CC :114-196 `content`.
    let content = element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                #(if props.show_intro_text {
                    element! { Text(content: "Let's get started.".to_string()) }.into_any()
                } else {
                    element! { Text(content: "Theme".to_string(), color: palette.permission, weight: Weight::Bold) }.into_any()
                })
                View(flex_direction: FlexDirection::Column) {
                    Text(
                        content: "Choose the text style that looks best with your terminal".to_string(),
                        weight: Weight::Bold,
                    )
                    #(if !help_text.is_empty() && !props.show_help_text_below {
                        Some(element! { Text(content: help_text.clone(), color: palette.inactive) })
                    } else {
                        None
                    })
                }
                Select(
                    is_disabled: false,
                    hide_indexes: false,
                    visible_option_count: options.len(),
                    options: options,
                    focused_index: focused_index,
                    selected_value: state.committed_value(),
                    visible_from_index: navigation.visible_from_index,
                    layout: SelectLayout::Compact,
                )
            }
            View(flex_direction: FlexDirection::Column, width: 100pct) {
                View(
                    flex_direction: FlexDirection::Column,
                    border_style: BorderStyle::Dashed,
                    border_top: true,
                    border_bottom: true,
                    border_left: false,
                    border_right: false,
                    border_color: palette.subtle,
                ) {
                    #(diff_lines.into_iter().map(|line| {
                        let line_color = tool_tone_color(palette, line.tone);
                        let background_color = line.background.map(|background| tool_background_color(palette, background));
                        let dim_text = line.dim;
                        if !line.segments.is_empty() {
                            element! {
                                View(flex_direction: FlexDirection::Row) {
                                    #(line.segments.into_iter().map(|segment| {
                                        let segment_background = segment
                                            .background
                                            .map(|background| tool_background_color(palette, background))
                                            .or(background_color);
                                        // ThemedText: `dimColor` wins over
                                        // `color` (`ThemedText.tsx:106-112`).
                                        let segment_color = if segment.dim_color {
                                            Some(palette.inactive)
                                        } else {
                                            segment.foreground.or(line_color)
                                        };
                                        let segment_dim = dim_text || segment.dim;
                                        element! {
                                            Text(
                                                content: segment.text,
                                                color: segment_color,
                                                background_color: segment_background,
                                                dim: segment_dim,
                                                wrap: TextWrap::NoWrap,
                                            )
                                        }
                                    }))
                                }
                            }.into_any()
                        } else {
                            element! {
                                Text(
                                    content: line.text,
                                    color: line_color,
                                    background_color: background_color,
                                    dim: dim_text,
                                    wrap: TextWrap::NoWrap,
                                )
                            }.into_any()
                        }
                    }))
                }
                Text(content: format!(" {syntax_footer}"), color: palette.inactive)
            }
        }
    }
    .into_any();

    // CC :228: onboarding's intro form is the content alone.
    if props.show_intro_text {
        return content;
    }

    // CC :199-226. The footer Box keeps Ink's default row direction, so the
    // help text below and the Esc hint share a row.
    let show_help_below = props.show_help_text_below && !help_text.is_empty();
    let footer = (!props.hide_esc_to_cancel).then(|| {
        if exit_state.pending {
            element! {
                View {
                    Text(
                        content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("Ctrl-C")),
                        color: palette.inactive,
                        italic: true,
                    )
                }
            }
            .into_any()
        } else {
            element! {
                View {
                    // CC `:211` `<Text dimColor italic>`: ThemedText's
                    // inactive foreground, which the hints inherit.
                    ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                        dim: false,
                        italic: true,
                        color: Some(palette.inactive),
                    })) {
                        Byline {
                            KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "select".to_string())
                            KeyboardShortcutHint(shortcut: "Esc".to_string(), action: "cancel".to_string())
                        }
                    }
                }
            }
            .into_any()
        }
    });
    element! {
        Fragment {
            View(flex_direction: FlexDirection::Column) {
                #(content)
            }
            View(margin_top: 1u32) {
                #(show_help_below.then(|| element! {
                    View(margin_left: 3u32) {
                        Text(content: help_text.clone(), color: palette.inactive)
                    }
                }))
                #(footer)
            }
        }
    }
    .into_any()
}
