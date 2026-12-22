//! Maps to: CC `ink/useTerminalNotification.ts`, the app's side of it: the
//! notification, bell and progress sequences are iocraft's
//! `hooks/use_terminal_notification.rs`, and this file hands components the
//! root's writer. It also keeps the parts of CC `ink/termio/osc.ts` that the
//! exit path writes with once the UI is gone (`graceful_shutdown.rs`).

use iocraft::prelude::*;

/// Maps to: CC `useTerminalNotification()` (`:25-31`). CC's writer is the
/// context Ink's root provides (`TerminalWriteProvider`, `ink.tsx:1684`), so
/// a notification sent after its component unmounted is still written; here
/// [`crate::main`] provides the root's handle the same way. A tree without
/// that provider, where CC throws, writes through the calling component's own
/// output, which goes away with it.
pub fn use_terminal_notification(hooks: &mut Hooks) -> TerminalNotificationHandle {
    let own = hooks.use_terminal_notification();
    hooks
        .try_use_context::<TerminalNotificationHandle>()
        .map(|root| root.clone())
        .unwrap_or(own)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalEscapeEnvironment<'a> {
    /// Matches official `env.terminal` for OSC terminator selection. Kitty uses
    /// ST to avoid beeps; other terminals use BEL.
    pub terminal: Option<&'a str>,
    /// Mirrors official `wrapForMultiplexer()` `$TMUX` branch.
    pub tmux: bool,
    /// Mirrors official `wrapForMultiplexer()` `$STY` branch for GNU screen.
    pub screen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalEscapeEnvironmentSnapshot {
    pub terminal: Option<String>,
    pub tmux: bool,
    pub screen: bool,
}

impl TerminalEscapeEnvironmentSnapshot {
    pub fn as_environment(&self) -> TerminalEscapeEnvironment<'_> {
        TerminalEscapeEnvironment {
            terminal: self.terminal.as_deref(),
            tmux: self.tmux,
            screen: self.screen,
        }
    }
}

pub fn terminal_escape_environment_snapshot_from_env(
    terminal: Option<String>,
    get_env: impl Fn(&str) -> Option<String>,
) -> TerminalEscapeEnvironmentSnapshot {
    TerminalEscapeEnvironmentSnapshot {
        terminal,
        tmux: get_env("TMUX").is_some(),
        screen: get_env("STY").is_some(),
    }
}

pub(crate) fn osc_terminator(env: &TerminalEscapeEnvironment<'_>) -> &'static str {
    if env.terminal == Some("kitty") {
        "\x1b\\"
    } else {
        "\x07"
    }
}

pub(crate) fn wrap_for_multiplexer(sequence: &str, env: &TerminalEscapeEnvironment<'_>) -> String {
    if env.tmux {
        let escaped = sequence.replace('\x1b', "\x1b\x1b");
        return format!("\x1bPtmux;{escaped}\x1b\\");
    }
    if env.screen {
        return format!("\x1bP{sequence}\x1b\\");
    }
    sequence.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_sequences_are_wrapped_for_tmux_and_screen_like_official() {
        let sequence = |env: &TerminalEscapeEnvironment<'_>| {
            wrap_for_multiplexer(&format!("\x1b]9;4;2;7{}", osc_terminator(env)), env)
        };

        assert_eq!(
            sequence(&TerminalEscapeEnvironment::default()),
            "\x1b]9;4;2;7\x07"
        );
        assert_eq!(
            sequence(&TerminalEscapeEnvironment {
                terminal: Some("kitty"),
                ..Default::default()
            }),
            "\x1b]9;4;2;7\x1b\\"
        );
        assert_eq!(
            sequence(&TerminalEscapeEnvironment {
                tmux: true,
                ..Default::default()
            }),
            "\x1bPtmux;\x1b\x1b]9;4;2;7\x07\x1b\\"
        );
        assert_eq!(
            sequence(&TerminalEscapeEnvironment {
                screen: true,
                ..Default::default()
            }),
            "\x1bP\x1b]9;4;2;7\x07\x1b\\"
        );
    }
}
