//! Maps to: CC `components/PromptInput/PromptInputHelpMenu.tsx`.

use crate::keybindings::types::ContextName;
use crate::keybindings::use_shortcut_display::use_shortcut_display;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// CC `:11-14` `formatShortcut`: "ctrl+o" → "ctrl + o".
fn format_shortcut(shortcut: &str) -> String {
    shortcut.replace('+', " + ")
}

/// The three columns' rows, in CC's order and under CC's conditions
/// (`:67-148`). `read(action, context, fallback)` supplies the shortcut CC
/// reads at `:27-56`; every one goes through `formatShortcut`.
fn help_menu_columns(mut read: impl FnMut(&str, ContextName, &str) -> String) -> [Vec<String>; 3] {
    let mut shortcut = |action: &str, context: ContextName, fallback: &str| {
        format_shortcut(&read(action, context, fallback))
    };
    let transcript = shortcut("app:toggleTranscript", ContextName::Global, "ctrl+o");
    let todos = shortcut("app:toggleTodos", ContextName::Global, "ctrl+t");
    let undo = shortcut("chat:undo", ContextName::Chat, "ctrl+_");
    let stash = shortcut("chat:stash", ContextName::Chat, "ctrl+s");
    let cycle_mode = shortcut("chat:cycleMode", ContextName::Chat, "shift+tab");
    let model_picker = shortcut("chat:modelPicker", ContextName::Chat, "alt+p");
    let fast_mode = shortcut("chat:fastMode", ContextName::Chat, "alt+o");
    let external_editor = shortcut("chat:externalEditor", ContextName::Chat, "ctrl+g");
    // CC reads `app:toggleTerminal` too; its row (`:59-65`) is behind
    // `TERMINAL_PANEL`.
    let _terminal = shortcut("app:toggleTerminal", ContextName::Global, "meta+j");
    let image_paste = shortcut("chat:imagePaste", ContextName::Chat, "ctrl+v");

    // CC `:91-96`: `"external" === 'ant' ? 'to cycle modes' : 'to auto-accept edits'`.
    let cycle_mode_action = if crate::utils::build_profile::build_audience().is_internal() {
        "to cycle modes"
    } else {
        "to auto-accept edits"
    };
    let mut third = vec![format!("{undo} to undo")];
    if crate::utils::platform::get_platform() != crate::utils::platform::Platform::Windows {
        third.push("ctrl + z to suspend".to_string());
    }
    third.push(format!("{image_paste} to paste images"));
    third.push(format!("{model_picker} to switch model"));
    if crate::utils::fast_mode::is_fast_mode_enabled()
        && crate::utils::fast_mode::is_fast_mode_available()
    {
        third.push(format!("{fast_mode} to toggle fast mode"));
    }
    third.push(format!("{stash} to stash prompt"));
    third.push(format!("{external_editor} to edit in $EDITOR"));
    if crate::keybindings::load_user_bindings::is_keybinding_customization_enabled() {
        third.push("/keybindings to customize".to_string());
    }
    [
        [
            "! for bash mode",
            "/ for commands",
            "@ for file paths",
            "& for background",
            "/btw for side question",
        ]
        .map(str::to_string)
        .to_vec(),
        vec![
            "double tap esc to clear input".to_string(),
            format!("{cycle_mode} {cycle_mode_action}"),
            format!("{transcript} for verbose output"),
            format!("{todos} to toggle tasks"),
            crate::components::prompt_input::utils::get_newline_instructions(),
        ],
        third,
    ]
}

/// CC `:69`, `:86`: `width={fixedWidth ? 24 : undefined}` and `35`.
const FIXED_COLUMN_WIDTHS: [u32; 2] = [24, 35];

#[derive(Default, Props)]
struct HelpMenuLayoutProps {
    columns: Vec<Vec<String>>,
    color: Option<Color>,
    fixed_width: bool,
    gap: u32,
    padding_x: u32,
}

/// CC's menu body (`:67-148`) over already-read rows, so the footer can lay
/// it out without mounting the menu's hooks.
#[component]
fn HelpMenuLayout(props: &HelpMenuLayoutProps) -> impl Into<AnyElement<'static>> {
    let color = props.color;
    let last = props.columns.len().saturating_sub(1);
    element! {
        View(
            flex_direction: FlexDirection::Row,
            padding_left: props.padding_x,
            padding_right: props.padding_x,
        ) {
            #(props.columns.iter().enumerate().map(|(index, rows)| element! {
                View(
                    flex_direction: FlexDirection::Column,
                    width: match FIXED_COLUMN_WIDTHS.get(index) {
                        Some(&width) if props.fixed_width => Size::Length(width),
                        _ => Size::Auto,
                    },
                    margin_right: if index < last { props.gap } else { 0 },
                ) {
                    #(rows.iter().map(|row| element! { Text(content: row.clone(), color: color) }))
                }
            }))
        }
    }
}

/// The rows `PromptInputFooter`'s menu (`paddingX={2}`, no gap, fixed widths,
/// `PromptInputFooter.tsx:161`) takes at `columns`. CC lays the menu out at
/// its natural height; the port's prompt reserves its footer rows up front,
/// so it lays the same rows out once and reads the height back — narrow
/// terminals shrink and wrap the columns. The shortcuts come from
/// `getShortcutDisplay`: the bindings the menu's `useShortcutDisplay` reads,
/// without mounting hooks.
pub fn prompt_input_help_menu_height(columns: usize) -> usize {
    let rows = help_menu_columns(|action, context, fallback| {
        crate::keybindings::shortcut_format::get_shortcut_display(action, &context, fallback)
    });
    element! {
        View(width: columns as u32) {
            HelpMenuLayout(columns: rows.to_vec(), fixed_width: true, padding_x: 2u32)
        }
    }
    .render(Some(columns))
    .height()
}

#[derive(Default, Props)]
pub struct PromptInputHelpMenuProps {
    pub dim_color: bool,
    pub fixed_width: bool,
    pub gap: u32,
    pub padding_x: u32,
}

/// Maps to CC `components/PromptInput/PromptInputHelpMenu.tsx#PromptInputHelpMenu`.
#[component]
pub fn PromptInputHelpMenu(
    props: &PromptInputHelpMenuProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let columns = help_menu_columns(|action, context, fallback| {
        use_shortcut_display(&mut hooks, action, context, fallback)
    });
    // CC `<Text dimColor={dimColor}>`: the theme's inactive foreground.
    let color = props
        .dim_color
        .then(|| hooks.use_context::<Theme>().inactive);
    element! {
        HelpMenuLayout(
            columns: columns.to_vec(),
            color: color,
            fixed_width: props.fixed_width,
            gap: props.gap,
            padding_x: props.padding_x,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};

    #[test]
    fn prompt_help_menu_remains_shortcut_grid() {
        let canvas = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                View(width: 100u32) {
                    PromptInputHelpMenu(
                        dim_color: true,
                        fixed_width: true,
                        padding_x: 2u32,
                    )
                }
            }
        }
        .render(Some(100));
        let text = canvas.to_string();
        assert!(text.contains("! for bash mode"), "canvas=\n{text}");
        assert!(!text.contains("Cometix Code v"), "canvas=\n{text}");
        // CC `paddingX={2}`: two columns of indent, no more.
        assert!(text.starts_with("  ! for bash mode"), "canvas=\n{text}");
    }

    audience_tests!(#[test] fn help_menu_shows_configured_shortcuts_like_official);

    /// CC `PromptInputHelpMenu.tsx:11-56`: the shortcut rows read the
    /// configured binding through `useShortcutDisplay` and space its `+`.
    fn help_menu_shows_configured_shortcuts_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::keybindings::parser::parse_chord;
        use crate::keybindings::types::ParsedBinding;
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        bindings.push(ParsedBinding {
            chord: parse_chord("ctrl+y"),
            action: Some("app:toggleTranscript".to_string()),
            context: ContextName::Global,
        });
        let runtime = crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings);
        let text = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                ContextProvider(value: Context::owned(runtime)) {
                    View(width: 120u32) {
                        PromptInputHelpMenu(fixed_width: true)
                    }
                }
            }
        }
        .render(Some(120))
        .to_string();
        assert!(
            text.contains("ctrl + y for verbose output"),
            "canvas=\n{text}"
        );
        assert!(text.contains("ctrl + t to toggle tasks"), "canvas=\n{text}");
        let cycle = if crate::utils::build_profile::build_audience().is_internal() {
            "shift + tab to cycle modes"
        } else {
            "shift + tab to auto-accept edits"
        };
        assert!(text.contains(cycle), "canvas=\n{text}");
        // The 35-column middle column wraps the longer newline instructions,
        // as CC's does; their head stays on the first row.
        let newline = crate::components::prompt_input::utils::get_newline_instructions();
        let head = &newline[..newline.find(" for").unwrap()];
        assert!(text.contains(head), "canvas=\n{text}");
        // CC `getBindingDisplayText` takes the LAST binding (`resolver.ts:72-76`)
        // and `chordToString` keeps `meta`: the defaults show these.
        assert!(text.contains("ctrl + shift + - to undo"), "canvas=\n{text}");
        assert!(text.contains("meta + p to switch model"), "canvas=\n{text}");
        assert_eq!(format_shortcut("ctrl+x ctrl+k"), "ctrl + x ctrl + k");
    }

    /// The footer reserves exactly the rows the menu draws, at every width:
    /// wide (no shrinking), narrow (all three columns shrink and wrap), and in
    /// between. CC draws the menu at its natural height (no clipping).
    #[test]
    fn footer_height_matches_the_drawn_menu_at_every_width() {
        let runtime = crate::keybindings::keybinding_context::KeybindingRuntime::new(
            crate::keybindings::load_user_bindings::load_keybindings_sync(),
        );
        for columns in [50usize, 60, 70, 80, 88, 93, 100, 120, 140] {
            let text = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    ContextProvider(value: Context::owned(runtime.clone())) {
                        View(width: columns as u32) {
                            PromptInputHelpMenu(dim_color: true, fixed_width: true, padding_x: 2u32)
                        }
                    }
                }
            }
            .render(Some(columns))
            .to_string();
            let drawn = text.trim_end_matches('\n').lines().count();
            assert_eq!(
                prompt_input_help_menu_height(columns),
                drawn,
                "columns={columns}\n{text}"
            );
        }
    }
}
