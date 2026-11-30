//! Maps to: CC `hooks/useExitOnCtrlCD.ts`.
//!
//! CC takes `useKeybindings` as its first parameter so that this file does not
//! import the keybindings module (an import cycle in CC's module graph, per
//! `useExitOnCtrlCDWithKeybindings.ts:10-11`). Rust has no such cycle, so the
//! hook calls [`use_keybindings`] itself and the parameter is gone. The
//! `onInterrupt` parameter is not ported: no CC 2.1.88 caller passes it.

use super::use_double_press::use_double_press;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{KeybindingHandlers, use_keybindings};
use iocraft::prelude::*;

/// Maps to: CC `hooks/useExitOnCtrlCD.ts:6-9` `ExitState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitState {
    pub pending: bool,
    pub key_name: Option<&'static str>,
}

impl ExitState {
    pub fn hint(self) -> Option<&'static str> {
        exit_hint_from_key_name(self.key_name)
    }
}

/// CC's `onExit` override (`useExitOnCtrlCD(…, onExit?)`).
pub type ExitHandler = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Maps to: CC `hooks/useExitOnCtrlCD.ts:45-95` `useExitOnCtrlCD`.
///
/// Registers `app:interrupt` / `app:exit` in the Global context and calls
/// `onExit ?? useApp().exit` on the second press. The default Ctrl+C/Ctrl+D
/// keys remain non-rebindable, while assigning either action to an additional
/// key works like CC. A no-op `onExit` (ThemePicker's `skipExitHandling`)
/// still takes the keys: it arms the "again to exit" hint and then does
/// nothing.
///
/// Presses are counted per action, as in CC: every key bound to `app:exit`
/// (Ctrl+C and Ctrl+D here, `default_bindings.rs`) presses the same counter,
/// so Ctrl+C then Ctrl+D is a double press.
///
/// Cometix-specific deviation (product requirement — skip in parity audits):
/// the hint names the key that was pressed (`exit_key_name`), where CC
/// names the action's key — "Ctrl-C" for `app:interrupt`, "Ctrl-D" for
/// `app:exit` — which would read "Press Ctrl-D again" after a Ctrl+C.
pub fn use_exit_on_ctrl_cd(
    hooks: &mut Hooks,
    on_exit: Option<ExitHandler>,
    is_active: bool,
) -> ExitState {
    let ctrl_c = use_double_press(hooks);
    let ctrl_d = use_double_press(hooks);
    // The name of the key each counter's pending press came from.
    let ctrl_c_key = hooks.use_state(|| "Ctrl-C");
    let ctrl_d_key = hooks.use_state(|| "Ctrl-D");
    let mut app = hooks.use_app();

    if ctrl_c.take_triggered() || ctrl_d.take_triggered() {
        match on_exit {
            Some(on_exit) => on_exit(),
            None => app.exit(),
        }
    }

    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let press = move |runtime: Option<KeybindingRuntime>, action_is_exit: bool| {
        move || {
            let keys = runtime
                .as_ref()
                .and_then(KeybindingRuntime::dispatching_keys);
            let (counter, mut key) = if action_is_exit {
                (ctrl_d, ctrl_d_key)
            } else {
                (ctrl_c, ctrl_c_key)
            };
            key.set(exit_key_name(keys.as_deref(), action_is_exit));
            counter.press();
            true
        }
    };
    let handlers: KeybindingHandlers = vec![
        (
            "app:interrupt".to_string(),
            Box::new(press(runtime.clone(), false)),
        ),
        (
            "app:exit".to_string(),
            Box::new(press(runtime.clone(), true)),
        ),
    ];
    use_keybindings(hooks, runtime, handlers, ContextName::Global, move || {
        is_active
    });

    let key_name = if ctrl_c.is_pending() {
        Some(ctrl_c_key.get())
    } else if ctrl_d.is_pending() {
        Some(ctrl_d_key.get())
    } else {
        None
    };

    ExitState {
        pending: key_name.is_some(),
        key_name,
    }
}

fn exit_hint_from_key_name(key_name: Option<&'static str>) -> Option<&'static str> {
    match key_name? {
        "Ctrl-C" => Some("Press Ctrl-C again to exit"),
        "Ctrl-D" => Some("Press Ctrl-D again to exit"),
        other => Some(intern(format!("Press {other} again to exit"))),
    }
}

/// The key name a press's hint uses: CC's spelling for Ctrl+C and Ctrl+D,
/// whichever action they are bound to; `chord_to_string`'s for another key.
/// Without the pressed keys (a handler called outside key dispatch) it is
/// CC's name for the action.
fn exit_key_name(
    keys: Option<&[crate::keybindings::types::ParsedKeystroke]>,
    action_is_exit: bool,
) -> &'static str {
    use crate::keybindings::parser::{chord_to_string, parse_keystroke};
    match keys {
        None | Some([]) if action_is_exit => "Ctrl-D",
        None | Some([]) => "Ctrl-C",
        Some([key]) if *key == parse_keystroke("ctrl+c") => "Ctrl-C",
        Some([key]) if *key == parse_keystroke("ctrl+d") => "Ctrl-D",
        Some(keys) => intern(chord_to_string(keys)),
    }
}

/// A `'static` copy of `text`, allocated once per distinct text. The texts
/// are the names of keys bound to `app:interrupt` / `app:exit` and their
/// hints, so the set stays as small as the user's bindings.
fn intern(text: String) -> &'static str {
    use std::collections::HashSet;
    use std::sync::{LazyLock, Mutex};
    static TEXTS: LazyLock<Mutex<HashSet<&'static str>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));
    let mut texts = TEXTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = texts.get(text.as_str()) {
        return existing;
    }
    let leaked: &'static str = Box::leak(text.into_boxed_str());
    texts.insert(leaked);
    leaked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::parser::{parse_chord, parse_keystroke};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn exit_key_name_follows_the_pressed_key() {
        let ctrl_c = [parse_keystroke("ctrl+c")];
        let ctrl_d = [parse_keystroke("ctrl+d")];
        let f6 = [parse_keystroke("f6")];
        // Ctrl+C and Ctrl+D keep CC's spelling whichever action they fire.
        assert_eq!(exit_key_name(Some(&ctrl_c), true), "Ctrl-C");
        assert_eq!(exit_key_name(Some(&ctrl_c), false), "Ctrl-C");
        assert_eq!(exit_key_name(Some(&ctrl_d), true), "Ctrl-D");
        // Another key is named as bound.
        assert_eq!(exit_key_name(Some(&f6), true), "f6");
        // Outside key dispatch: CC's name for the action.
        assert_eq!(exit_key_name(None, true), "Ctrl-D");
        assert_eq!(exit_key_name(None, false), "Ctrl-C");
        assert_eq!(
            exit_hint_from_key_name(Some("f6")),
            Some("Press f6 again to exit")
        );
    }

    #[derive(Default, Props)]
    struct ExitProbeProps {
        exits: Option<Arc<AtomicUsize>>,
    }

    #[component]
    fn ExitProbe(props: &ExitProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let exits = props.exits.clone().unwrap_or_default();
        let on_exit: ExitHandler = {
            let exits = exits.clone();
            Arc::new(move || {
                exits.fetch_add(1, Ordering::SeqCst);
            })
        };
        let state = use_exit_on_ctrl_cd(&mut hooks, Some(on_exit), true);
        element! {
            Text(content: format!(
                "exits={} hint={}",
                exits.load(Ordering::SeqCst),
                state.hint().unwrap_or("none"),
            ))
        }
    }

    /// One key per frame under the default bindings plus F6 for `app:exit`,
    /// all inside the double-press window (800 ms, product time: CC
    /// useDoublePress.ts:6); returns the frame after the last key. `on_exit`
    /// runs from the probe's render body and bumps an atomic, so a render
    /// after the double press could exit again: the run's exit key renders
    /// the whole tree once more, and its frame must show no more exits.
    fn settle(keys_in_order: Vec<KeyEvent>) -> String {
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: parse_chord("f6"),
            action: Some("app:exit".to_string()),
            context: ContextName::Global,
        });
        let app = element! {
            ContextProvider(value: Context::owned(KeybindingRuntime::new(bindings))) {
                ExitProbe(exits: Some(Arc::new(AtomicUsize::new(0))))
            }
        }
        .into_any();
        let played = play_keys(
            app,
            (80, 3),
            KeyBatch::each(keys_in_order.into_iter().map(TerminalEvent::Key).collect()),
        );
        let settled = played.settled.last().expect("a frame").to_string();
        let last = played.frames.last().expect("a frame").to_string();
        let exits = |frame: &str| {
            frame
                .split_once("exits=")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .map(str::to_string)
        };
        assert_eq!(
            exits(&last),
            exits(&settled),
            "exited again after the last key:\n{last}"
        );
        settled
    }

    #[test]
    fn the_exit_hint_names_the_key_that_was_pressed() {
        let ctrl = |c| {
            let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(c));
            key.modifiers = KeyModifiers::CONTROL;
            key
        };
        let f6 = || KeyEvent::new(KeyEventKind::Press, KeyCode::F(6));
        // Ctrl+C is bound to app:exit and still reads Ctrl-C.
        assert!(settle(vec![ctrl('c')]).contains("exits=0 hint=Press Ctrl-C again to exit"));
        assert!(settle(vec![ctrl('c'), ctrl('c')]).contains("exits=1 "));
        // Counted per action: every key bound to app:exit completes the
        // double press another one started.
        assert!(settle(vec![ctrl('c'), ctrl('d')]).contains("exits=1 "));
        assert!(settle(vec![ctrl('d'), f6()]).contains("exits=1 "));
        // A key a user binds to app:exit is named as bound.
        assert!(settle(vec![f6()]).contains("exits=0 hint=Press f6 again to exit"));
    }
}
