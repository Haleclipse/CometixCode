//! Maps to: CC `components/InvalidConfigDialog.tsx`.
//!
//! What an interactive session shows instead of starting when the global config
//! does not parse. Reset writes the default config over the file; what was
//! there survives only as the copy the config read below leaves in `backups/`.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::keybindings::keybinding_provider_setup::KeybindingSetup;
use crate::state::app_state::{AppStateProvider, ProviderChildren};
use crate::utils::errors::ConfigParseError;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::io::IsTerminal as _;
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default, Props)]
pub struct InvalidConfigDialogProps<'a> {
    pub file_path: String,
    pub error_description: String,
    pub on_exit: HandlerMut<'a, ()>,
    pub on_reset: HandlerMut<'a, ()>,
}

/// Maps to: CC `InvalidConfigDialog.tsx:29-66`.
#[component]
pub fn InvalidConfigDialog<'a>(
    props: &mut InvalidConfigDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let error_color = hooks.use_context::<Theme>().error;
    let options = [
        ("Exit and fix manually", "exit"),
        ("Reset with default configuration", "reset"),
    ]
    .map(|(label, value)| SelectOptionData {
        label: label.to_string(),
        value: value.to_string(),
        ..Default::default()
    })
    .to_vec();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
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
    let mut dialog_cancelled = hooks.use_state(|| false);

    // CC `handleSelect` (`:36-42`), and `onExit` as both `onCancel`s.
    if let Some(value) = events.take_accepted() {
        if value == "exit" {
            (props.on_exit)(());
        } else {
            (props.on_reset)(());
        }
    }
    if events.take_cancelled() || dialog_cancelled.get() {
        dialog_cancelled.set(false);
        (props.on_exit)(());
    }

    let navigation = state.navigation.snapshot();
    let mut path_segment = StyledSegment::new(props.file_path.clone());
    path_segment.styles.bold = Some(true);

    element! {
        Dialog(
            title: "Configuration Error".to_string(),
            color: Some(error_color),
            on_cancel: move |_| dialog_cancelled.set(true),
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(
                    segments: Some(vec![
                        StyledSegment::new("The configuration file at "),
                        path_segment,
                        StyledSegment::new(" contains invalid JSON."),
                    ]),
                    wrap: TextWrap::Wrap,
                )
                Text(content: props.error_description.clone(), wrap: TextWrap::Wrap)
            }
            View(flex_direction: FlexDirection::Column) {
                Text(content: "Choose an option:".to_string(), weight: Weight::Bold)
                Select(
                    options: options,
                    focused_index: navigation.focused_index().unwrap_or(0),
                    visible_option_count: navigation.visible_option_count,
                    visible_from_index: navigation.visible_from_index,
                )
            }
        }
    }
}

/// Whether the reset was chosen; `None` while neither option has been.
type ResetChoice = Arc<Mutex<Option<bool>>>;

#[derive(Default, Props)]
struct InvalidConfigDialogMountProps {
    file_path: String,
    error_description: String,
    reset: ResetChoice,
}

/// CC's `onExit` and `onReset` (`:94-108`). Each unmounts, which here takes the
/// app handle a component holds.
#[component]
fn InvalidConfigDialogMount(
    props: &InvalidConfigDialogMountProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let app = hooks.use_app();
    // Ink's raw mode flags (`App.tsx:304-310`), as the interactive root's.
    hooks
        .use_context_mut::<SystemContext>()
        .set_keyboard_enhancement_flags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
    let choose = |reset: bool| {
        let choice = props.reset.clone();
        let mut app = app;
        move |()| {
            let mut chosen = choice.lock().unwrap_or_else(PoisonError::into_inner);
            // CC ends the process on the first of the two. Keys of one read can
            // reach these out of order here, so a reset never overrides an exit.
            *chosen = Some(reset && chosen.unwrap_or(true));
            app.exit();
        }
    };

    element! {
        InvalidConfigDialog(
            file_path: props.file_path.clone(),
            error_description: props.error_description.clone(),
            on_exit: choose(false),
            on_reset: choose(true),
        )
    }
}

/// Maps to: CC `InvalidConfigDialog.tsx:68-115` `showInvalidConfigDialog`, which
/// ends the process itself. The theme is fixed: the config that names one is
/// what did not parse.
pub fn show_invalid_config_dialog(error: ConfigParseError) -> ! {
    // What was typed before Ink reads the terminal is captured
    // (`cli.tsx:297-298`), so no dialog sees it; a typed-ahead `2` would
    // reset the config. The capture stops as Ink's App mounts
    // (`App.tsx:292-295`), and what reached the terminal after it is dropped.
    crate::utils::early_input::stop_capturing_early_input();
    #[cfg(unix)]
    if std::io::stdin().is_terminal() {
        // SAFETY: only discards the input the descriptor has not read.
        unsafe { libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH) };
    }
    // `getBaseRenderOptions(false)` (`:81`).
    crate::utils::render_options::get_stdin_override();
    // CC's `render` wraps the tree in `ThemeProvider` (`ink.ts:14-22`), whose
    // first render reads `getGlobalConfig().theme` (`ThemeProvider.tsx:46-48`):
    // the read that reports the broken file and keeps a copy of it.
    let _ = crate::utils::config::load_global_config();
    if !std::io::stdin().is_terminal() {
        // With no terminal to read a key from, CC's Ink shows its raw mode
        // error here and the process ends with 0. Its stack trace is not
        // ported.
        eprintln!(
            "Configuration error in {}: {}",
            error.file_path, error.message
        );
        crate::utils::graceful_shutdown::force_exit(0);
    }

    let reset = ResetChoice::default();
    let children = {
        let file_path = error.file_path.clone();
        let error_description = error.message.clone();
        let reset = reset.clone();
        ProviderChildren::new(move || {
            element! {
                KeybindingSetup {
                    InvalidConfigDialogMount(
                        file_path: file_path.clone(),
                        error_description: error_description.clone(),
                        reset: reset.clone(),
                    )
                }
            }
            .into_any()
        })
    };
    let mut app = element! {
        ContextProvider(value: Context::owned(crate::utils::theme::DARK)) {
            AppStateProvider(children: children)
        }
    };

    let runtime = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
    let rendered = runtime.block_on(async {
        app.render_loop()
            .ignore_ctrl_c()
            .stdout(crate::utils::asciicast::RecordingStdout(std::io::stdout()))
            .await
    });
    if let Err(error) = rendered {
        eprintln!("{error}");
        crate::utils::graceful_shutdown::force_exit(1);
    }

    let choice = *reset.lock().unwrap_or_else(PoisonError::into_inner);
    let code = match choice {
        Some(true) => {
            let written = crate::utils::slow_operations::write_file_sync_deprecated(
                std::path::Path::new(&error.file_path),
                &format!("{:#}", error.default_config),
                false,
            );
            match written {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("{error}");
                    1
                }
            }
        }
        Some(false) => 1,
        // The double Ctrl+C unmounts and chooses nothing.
        None => 0,
    };
    crate::utils::graceful_shutdown::force_exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// CC ends the process on the first choice. Here the keys of one read can
    /// reach the callbacks out of order, and an exit among them must hold.
    #[test]
    fn a_cancel_read_with_a_confirm_does_not_reset() {
        let reset = ResetChoice::default();
        let mut app = element! {
            ContextProvider(value: Context::owned(crate::utils::theme::DARK)) {
                #(vec![crate::keybindings::keybinding_provider_setup::test_keybinding_root(
                    element! {
                        InvalidConfigDialogMount(
                            file_path: "file".to_string(),
                            error_description: "error".to_string(),
                            reset: reset.clone(),
                        )
                    }
                    .into_any(),
                )])
            }
        };
        let (keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(80, 24),
            ));
        futures::executor::block_on(async {
            for (marker, key_to_send) in [
                ("Choose an option", key(KeyCode::Down)),
                ("❯ 2.", key(KeyCode::Esc)),
            ] {
                eprintln!("waiting for {marker:?}");
                while !frames
                    .next()
                    .await
                    .expect("the dialog stays up")
                    .to_string()
                    .contains(marker)
                {}
                keys.send(key_to_send).await.unwrap();
            }
            keys.send(key(KeyCode::Enter)).await.unwrap();
            while frames.next().await.is_some() {}
        });
        assert_eq!(*reset.lock().unwrap(), Some(false));
    }
}
