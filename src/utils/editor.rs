//! Maps to: CC `utils/editor.ts`.
//!
//! The external-editor resolver, GUI-editor classification and
//! `openFileInExternalEditor`. CC's terminal-editor branch enters the
//! alternate screen through `instances.get(process.stdout)`; here that
//! handoff is `AppHandle::suspend_terminal` on the `ExternalEditorRuntime`
//! the prompt-editor flow already carries, awaited until the render loop has
//! released raw mode and the editor exits (CC blocks in `spawnSync` between
//! `enterAlternateScreen` and `exitAlternateScreen`).

use crate::utils::process_env::JsTruthy;
use crate::utils::prompt_editor::ExternalEditorRuntime;
use regex::Regex;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// CC `:20-30` `GUI_EDITORS`: GUI editors that open in a separate window and
/// can be spawned detached without fighting the TUI for stdin.
const GUI_EDITORS: [&str; 9] = [
    "code",
    "cursor",
    "windsurf",
    "codium",
    "subl",
    "atom",
    "gedit",
    "notepad++",
    "notepad",
];

/// CC `:34` `PLUS_N_EDITORS`: editors that accept `+N` as a goto-line
/// argument. JS `\b` is ASCII; pinned with `(?-u:\b)`.
static PLUS_N_EDITORS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(vi|vim|nvim|nano|emacs|pico|micro|helix|hx)(?-u:\b)")
        .expect("valid PLUS_N_EDITORS pattern")
});

/// CC `:37` `VSCODE_FAMILY`: VS Code and forks use `-g file:line`.
const VSCODE_FAMILY: [&str; 4] = ["code", "cursor", "windsurf", "codium"];

/// CC `:13-15` `isCommandAvailable`: `!!whichSync(command)`.
fn is_command_available(command: &str) -> bool {
    crate::utils::which::which_sync(command).is_some()
}

/// Node `path.basename` with the platform's separators (no suffix): trailing
/// separators are dropped, a path of only separators has an empty basename,
/// and `.` / `..` are their own basename (`foo/.` is `.`, not `foo`). On
/// Windows a drive prefix is skipped (`C:` is empty, `C:x` is `x`).
fn basename(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let mut rest = path;
    if cfg!(windows)
        && rest.len() >= 2
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
    {
        rest = &rest[2..];
    }
    let trimmed = rest.trim_end_matches(separators);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(separators)
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

/// Maps to: CC `:49-52` `classifyGuiEditor`: the matched GUI family name for
/// goto-line argv selection, or `None` for terminal editors. Uses basename so
/// `/home/alice/code/bin/nvim` does not match `code` via its directory.
pub fn classify_gui_editor(editor: &str) -> Option<&'static str> {
    let first = editor.split(' ').next().unwrap_or("");
    let base = basename(first);
    GUI_EDITORS
        .iter()
        .copied()
        .find(|family| base.contains(family))
}

/// Maps to: CC `:58-67` `guiGotoArgv`: VS Code family uses `-g file:line`;
/// `subl` uses bare `file:line`; others do not support goto-line.
fn gui_goto_argv(gui_family: &str, file_path: &str, line: Option<usize>) -> Vec<String> {
    // CC `if (!line)`: no line, or 0.
    let Some(line) = line.filter(|line| *line != 0) else {
        return vec![file_path.to_string()];
    };
    if VSCODE_FAMILY.contains(&gui_family) {
        return vec!["-g".to_string(), format!("{file_path}:{line}")];
    }
    if gui_family == "subl" {
        return vec![format!("{file_path}:{line}")];
    }
    vec![file_path.to_string()]
}

/// CC spawns with `shell: true` on Windows: Node hands the command string
/// verbatim as `cmd.exe /d /s /c "<command>"` (`windowsVerbatimArguments`).
/// Rust's `Command::arg` would re-quote it by MSVC rules (backslash-escaping
/// the embedded quotes, which cmd.exe does not read as escapes), so the
/// command string goes through `raw_arg` as-is.
#[cfg(windows)]
fn windows_shell(command_line: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new("cmd");
    command.args(["/d", "/s", "/c"]);
    command.raw_arg(format!("\"{command_line}\""));
    command
}

/// `spawn(..., { detached: true, stdio: 'ignore' })` for a GUI editor: its
/// stdio is closed and it is cut loose from the TUI's process group and
/// session, so terminal signals do not reach it and it outlives the parent.
fn detach_gui(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Node's `detached` makes the child a session leader (`setsid`).
        unsafe {
            command.pre_exec(|| {
                // The outer `unsafe` only covers `pre_exec`; a closure is its
                // own body, so the call needs its own unsafe block.
                if unsafe { libc::setsid() } == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // libuv maps Node's `detached` to these two flags on Windows.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
}

/// Maps to: CC `:81-162` `openFileInExternalEditor`.
///
/// Launch a file in the user's external editor. GUI editors spawn detached
/// and return at once; terminal editors block until the editor exits through
/// the terminal handoff. Returns true if the editor was launched, false if no
/// editor is available (as CC); a GUI spawn error is only logged and still
/// reads true, while a terminal editor that fails to spawn reads false.
///
/// `runtime` stands for CC's `instances.get(process.stdout)`; its absence is
/// CC's missing Ink instance (false for the terminal-editor branch only).
pub async fn open_file_in_external_editor(
    runtime: Option<ExternalEditorRuntime>,
    file_path: &str,
    line: Option<usize>,
) -> bool {
    let Some(editor) = get_external_editor() else {
        return false;
    };

    // CC `:91-94`: split into binary + extra args so multi-word values like
    // `code --wait` propagate all tokens.
    let parts = editor.split(' ').collect::<Vec<_>>();
    let base = parts.first().copied().unwrap_or(editor.as_str());
    let gui_family = classify_gui_editor(&editor);

    if let Some(gui_family) = gui_family {
        let goto_argv = gui_goto_argv(gui_family, file_path, line);
        // CC `:96-119`: spawn detached with stdio ignored.
        #[cfg(windows)]
        let spawned = {
            // CC `:100-106`: shell: true so `code.cmd` and friends resolve;
            // quote each arg so paths with spaces survive.
            let goto_str = goto_argv
                .iter()
                .map(|arg| format!("\"{arg}\""))
                .collect::<Vec<_>>()
                .join(" ");
            let mut command = windows_shell(&format!("{editor} {goto_str}"));
            // CC's spawn inherits process.env (no env option given); the
            // carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut command);
            detach_gui(&mut command);
            command.spawn()
        };
        #[cfg(not(windows))]
        let spawned = {
            // POSIX: argv array with no shell — injection-safe.
            let mut command = Command::new(base);
            command.args(&parts[1..]).args(&goto_argv);
            // CC's spawn inherits process.env (no env option given); the
            // carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut command);
            detach_gui(&mut command);
            command.spawn()
        };
        match spawned {
            Ok(mut child) => {
                // CC `child.unref()`: the TUI does not wait; a detached
                // reaper thread collects the status so the child cannot
                // linger as a zombie.
                let _ = std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            // CC `:113-119`: a spawn error is logged, not fatal; the call
            // still returns true.
            Err(error) => crate::utils::debug::log_for_debugging_with_level(
                &format!("editor spawn failed: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            ),
        }
        return true;
    }

    // CC `:122-125`: terminal editors take over the terminal.
    let Some(runtime) = runtime else {
        return false;
    };
    // CC `:129`: only prepend +N for editors known to support it.
    let goto_line = line
        .filter(|line| *line != 0)
        .filter(|_| PLUS_N_EDITORS.is_match(&basename(base)));
    let file_path = file_path.to_string();
    #[cfg(windows)]
    let editor_string = editor.clone();
    #[cfg(not(windows))]
    let (base_string, editor_args) = (
        base.to_string(),
        parts[1..]
            .iter()
            .map(|arg| arg.to_string())
            .collect::<Vec<_>>(),
    );
    let result = runtime
        .hand_off_terminal(move || {
            #[cfg(windows)]
            let mut command = {
                // CC `:134-143`: shell: true so cmd.exe builtins resolve;
                // the command string is quoted explicitly.
                let line_arg = goto_line
                    .map(|line| format!("+{line} "))
                    .unwrap_or_default();
                windows_shell(&format!("{editor_string} {line_arg}\"{file_path}\""))
            };
            #[cfg(not(windows))]
            let mut command = {
                let mut command = Command::new(&base_string);
                command.args(&editor_args);
                if let Some(line) = goto_line {
                    command.arg(format!("+{line}"));
                }
                command.arg(&file_path);
                command
            };
            crate::utils::subprocess_env::apply_process_env_std(&mut command);
            command.status().map(|_| ())
        })
        .await;
    match result {
        Ok(Ok(())) => true,
        // CC `:152-157`: a spawn error is logged and reads as false.
        Ok(Err(error)) => {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("editor spawn failed: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            false
        }
        // CC has no such path: a failed terminal release throws before the
        // editor runs. Log it apart from a spawn failure.
        Err(error) => {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("editor terminal handoff failed: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            false
        }
    }
}

/// Resolves `$VISUAL`, `$EDITOR`, then the official `code`, `vi`, `nano`
/// fallback order.
///
/// Maps to: CC `utils/editor.ts:164-183` `getExternalEditor = memoize(...)` —
/// resolved once per process. The fallback probe stats every `PATH`
/// directory, and `PromptInput` asks on every render (to decide whether the
/// external-editor keybinding is live, and for its hint); unmemoized, that
/// probe was about a fifth of each keystroke's update. Tests that vary
/// `$VISUAL`/`$EDITOR` rely on nextest's per-test process, exactly as CC's
/// tests do on a fresh module instance. The `win32` branch (`:176-178`,
/// `start /wait notepad`) is not taken (PD-W1, UI-103): the argv in
/// `prompt_editor.rs` runs without a shell, where `start` is no program, and
/// the resolver is shared, so `open_file_in_external_editor` — whose Windows
/// branches do go through cmd — also sees `None` instead of notepad there.
pub fn get_external_editor() -> Option<String> {
    static RESOLVED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    RESOLVED.get_or_init(resolve_external_editor).clone()
}

fn resolve_external_editor() -> Option<String> {
    use crate::utils::string_utils::JsTrim;
    let configured = crate::utils::process_env::var("VISUAL")
        .map(|value| value.js_trim().to_string())
        .truthy()
        .or_else(|| {
            crate::utils::process_env::var("EDITOR")
                .map(|value| value.js_trim().to_string())
                .truthy()
        });
    configured.or_else(|| {
        ["code", "vi", "nano"]
            .into_iter()
            .find(|candidate| is_command_available(candidate))
            .map(str::to_string)
    })
}
