//! External-editor terminal handoff.
//!
//! Maps to: CC `utils/promptEditor.ts` and `utils/editor.ts`.
//! Framework side: `AppHandle::suspend_terminal` releases raw mode, runs a
//! synchronous closure, then restores modes and force-repaints. Application
//! side (this module): resolve `$VISUAL`/`$EDITOR` without a shell, write
//! prompt temp files, launch the editor inside the handoff closure, and read
//! the result back after the user-triggered child exits.

use crate::utils::process_env::JsTruthy;
use iocraft::hooks::AppHandle;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorResult {
    pub content: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy)]
pub struct ExternalEditorRuntime {
    app: AppHandle,
}

impl ExternalEditorRuntime {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    pub async fn edit_file(&self, file_path: &Path) -> EditorResult {
        if !file_path.is_file() {
            return EditorResult::default();
        }
        let (Some(editor), Some((program, mut args))) =
            (get_external_editor(), external_editor_command())
        else {
            return EditorResult::default();
        };
        // CC `promptEditor.ts:85` names the `getExternalEditor()` string.
        let editor_name = crate::utils::ide::to_ide_display_name(Some(&editor));
        let program_exists = command_exists(&program);
        args.push(file_path.to_string_lossy().into_owned());

        // Framework owns terminal handoff; this layer only resolves the editor
        // argv and launches it. The closure must be synchronous: the render
        // loop blocks until it returns, then reacquires raw mode and repaints.
        let mut app = self.app;
        let receiver = app.suspend_terminal(move || {
            let mut command = std::process::Command::new(&program);
            // CC `promptEditor.ts` execSync_DEPRECATED inherits process.env; the carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut command);
            command.args(&args).status()
        });

        // CC `promptEditor.ts:66-92` runs `${editorCommand} "${filePath}"`
        // through the shell and reads a non-zero numeric `status` as
        // `<toIDEDisplayName(editor)> exited with code <status>`; an error
        // without one (the child killed by a signal, the read-back failing)
        // gives no message.
        let exited_with = |code: i32| EditorResult {
            content: None,
            error: Some(format!("{editor_name} exited with code {code}")),
        };
        let status = match receiver.await {
            Ok(Ok(Ok(status))) => status,
            Ok(Ok(Err(error))) => {
                return match shell_status_for_spawn_error(&error, program_exists) {
                    Some(code) => exited_with(code),
                    None => EditorResult::default(),
                };
            }
            Ok(Err(error)) => {
                // release_terminal failed; the closure never ran.
                return EditorResult {
                    content: None,
                    error: Some(format!("Failed to release terminal: {error}")),
                };
            }
            Err(_) => {
                // oneshot dropped (render loop exited mid-handoff).
                return EditorResult {
                    content: None,
                    error: Some("External editor handoff was interrupted".to_string()),
                };
            }
        };

        if !status.success() {
            return match status.code() {
                Some(code) => exited_with(code),
                None => EditorResult::default(),
            };
        }
        // CC `:74` reads inside the same `try`: a failed read has no numeric
        // `status` and ends in `:92`'s `{ content: null }`. `utf-8` decoding
        // replaces invalid bytes with U+FFFD.
        match std::fs::read(file_path) {
            Ok(bytes) => EditorResult {
                content: Some(String::from_utf8_lossy(&bytes).into_owned()),
                error: None,
            },
            Err(_) => EditorResult::default(),
        }
    }

    pub async fn edit_prompt(&self, current_prompt: &str) -> EditorResult {
        let path = unique_prompt_path();
        let write_result = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(current_prompt.as_bytes())?;
                file.sync_all()
            });
        if let Err(error) = write_result {
            return EditorResult {
                content: None,
                error: Some(error.to_string()),
            };
        }

        let mut result = self.edit_file(&path).await;
        let _ = std::fs::remove_file(&path);
        if let Some(content) = result.content.as_mut() {
            // Editors commonly add one final newline. Preserve intentional
            // blank lines, matching the official helper.
            if content.ends_with('\n') && !content.ends_with("\n\n") {
                content.pop();
                if content.ends_with('\r') {
                    content.pop();
                }
            }
        }
        result
    }
}

fn unique_prompt_path() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // CC `promptEditor.ts:143` `generateTempFilePath()`: `join(tmpdir(), …)`.
    crate::utils::node_os::tmpdir()
        .join(format!("cometix-prompt-{}-{nanos}.md", std::process::id()))
}

/// The status CC's shell gives for an editor this launch could not start:
/// CC runs `${editorCommand} "${filePath}"` through `/bin/sh -c`
/// (`promptEditor.ts:68-71`), and bash's `shell_execve` exits 127 for a
/// command it cannot find and 126 for one it found but cannot execute —
/// no permission, a directory, a missing `#!` interpreter (ENOENT on a
/// program that exists), ENOTDIR, ELOOP, ENAMETOOLONG, ETXTBSY. `None`
/// for a failure before exec (fork, resources), which has no status.
///
/// Deviation: a `#!`-less executable, which the shell runs as a script, is
/// left to std's spawn (macOS falls back to `sh` like `execvp`; glibc's
/// `posix_spawnp` may not, and then it reads as 126). POSIX only: CC on
/// Windows goes through cmd.exe, whose codes differ
/// (`docs/WINDOWS_TEST_CHECKLIST.md`).
#[cfg(unix)]
fn shell_status_for_spawn_error(error: &std::io::Error, program_exists: bool) -> Option<i32> {
    match error.raw_os_error() {
        Some(libc::ENOENT) if program_exists => Some(126),
        Some(libc::ENOENT) => Some(127),
        Some(
            libc::EACCES
            | libc::EPERM
            | libc::EISDIR
            | libc::ENOEXEC
            | libc::ENOTDIR
            | libc::ELOOP
            | libc::ENAMETOOLONG
            | libc::ETXTBSY,
        ) => Some(126),
        _ => None,
    }
}

#[cfg(not(unix))]
fn shell_status_for_spawn_error(_error: &std::io::Error, _program_exists: bool) -> Option<i32> {
    None
}

fn command_exists(command: &str) -> bool {
    let candidate = Path::new(command);
    if candidate.components().count() > 1 {
        return candidate.is_file();
    }
    // CC `editor.ts:14` resolves through `which`, which reads the startup
    // PATH (Bun.which), as `utils/which.rs` does.
    crate::utils::process_env::startup_snapshot()
        .var_os("PATH")
        .is_some_and(|path| {
            std::env::split_paths(path).any(|directory| directory.join(command).is_file())
        })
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
/// tests do on a fresh module instance. The `win32` branch (`:175-178`,
/// `start /wait notepad`) is not taken: the argv below runs without a shell,
/// where `start` is no program.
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
    // `isCommandAvailable` (`editor.ts:13-15`) is `!!whichSync(command)`.
    configured.or_else(|| {
        ["code", "vi", "nano"]
            .into_iter()
            .find(|candidate| crate::utils::which::which_sync(candidate).is_some())
            .map(str::to_string)
    })
}

/// The external editor as the argv this port runs directly, never by a shell.
pub fn external_editor_command() -> Option<(String, Vec<String>)> {
    let editor = get_external_editor()?;

    // This mirrors CC's simple whitespace split. Direct argv execution avoids
    // command substitution and other shell expansion from file paths.
    let mut parts = editor
        .split_ascii_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    let program = parts.remove(0);
    if parts.is_empty() {
        match editor.as_str() {
            "code" => parts.push("-w".to_string()),
            "subl" => parts.push("--wait".to_string()),
            _ => {}
        }
    }
    Some((program, parts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn unique_prompt_paths_do_not_alias() {
        let one = unique_prompt_path();
        std::thread::sleep(std::time::Duration::from_micros(1));
        let two = unique_prompt_path();
        assert_ne!(one, two);
    }

    #[cfg(unix)]
    #[iocraft::component]
    fn PromptEditorHarness(mut hooks: iocraft::Hooks) -> impl Into<iocraft::AnyElement<'static>> {
        use iocraft::prelude::*;
        let mut app = hooks.use_app();
        let runtime = ExternalEditorRuntime::new(app);
        let mut result = hooks.use_state(|| "pending".to_string());
        let display = result.read().clone();
        hooks.use_future(async move {
            let edited = runtime.edit_prompt("original").await;
            result.set(
                edited
                    .content
                    .unwrap_or_else(|| edited.error.unwrap_or_else(|| "no content".to_string())),
            );
            app.exit();
        });
        element!(Text(content: display))
    }

    #[cfg(unix)]
    #[test]
    fn raw_mode_safe_handoff_reads_back_explicit_editor_changes() {
        use futures::StreamExt;
        use iocraft::prelude::*;
        use std::os::unix::fs::PermissionsExt;

        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script = std::env::temp_dir().join(format!(
            "cometix-fake-editor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&script, "#!/bin/sh\nprintf 'edited by child\\n' > \"$1\"\n")
            .expect("write fake editor");
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&script, permissions).unwrap();
        let _visual = EnvVarGuard::set("VISUAL", &script);

        let canvases = futures::executor::block_on(
            element!(PromptEditorHarness)
                .mock_terminal_render_loop(MockTerminalConfig::default())
                .collect::<Vec<_>>(),
        );

        let _ = std::fs::remove_file(script);
        assert!(
            canvases
                .iter()
                .any(|canvas| canvas.to_string().contains("edited by child"))
        );
    }

    /// Runs the harness with `$VISUAL` set to `editor`; the last frame's text.
    #[cfg(unix)]
    fn edit_prompt_with(editor: &str) -> String {
        use futures::StreamExt;
        use iocraft::prelude::*;
        let _visual = EnvVarGuard::set("VISUAL", editor);
        let canvases = futures::executor::block_on(
            element!(PromptEditorHarness)
                .mock_terminal_render_loop(MockTerminalConfig::default())
                .collect::<Vec<_>>(),
        );
        canvases
            .last()
            .map(|canvas| canvas.to_string())
            .unwrap_or_default()
    }

    /// CC `promptEditor.ts:66-92`: the shell CC runs the editor through
    /// exits 127 for a command it cannot find, read as `<toIDEDisplayName>
    /// exited with code 127`. (One editor per test: the editor is resolved
    /// once per process.)
    #[cfg(unix)]
    #[test]
    fn a_missing_editor_reads_as_the_official_shell_status_127() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let missing = format!("cometix-no-such-editor-{}", std::process::id());
        let frame = edit_prompt_with(&missing);
        let expected = format!(
            "{} exited with code 127",
            crate::utils::ide::to_ide_display_name(Some(&missing))
        );
        assert!(
            expected.starts_with("Cometix-no-such-editor-"),
            "{expected}"
        );
        assert!(frame.contains(&expected), "frame=\n{frame}");
    }

    /// An executable script at a fresh temp path with `body`, and the path
    /// of the marker file the script can touch as `"$0.ran"`.
    #[cfg(unix)]
    fn fake_editor(name: &str, body: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let script =
            std::env::temp_dir().join(format!("cometix-{name}-editor-{}", std::process::id()));
        std::fs::write(&script, body).expect("write fake editor");
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&script, permissions).unwrap();
        let marker = PathBuf::from(format!("{}.ran", script.display()));
        (script, marker)
    }

    /// CC `promptEditor.ts:76-92`: an editor a signal killed has no numeric
    /// `status`, so there is no message. The marker proves the script ran.
    #[cfg(unix)]
    #[test]
    fn a_signalled_editor_gives_no_message_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let (script, marker) = fake_editor("signalled", "#!/bin/sh\n: > \"$0.ran\"\nkill -9 $$\n");
        let frame = edit_prompt_with(&script.display().to_string());
        let ran = marker.exists();
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_file(&marker);
        assert!(ran, "the editor ran");
        assert!(frame.contains("no content"), "frame=\n{frame}");
    }

    /// CC's shell exits 126 for a program it finds but cannot execute; a
    /// `#!` naming a missing interpreter is one (bash `shell_execve`), where
    /// a direct spawn reads ENOENT.
    #[cfg(unix)]
    #[test]
    fn a_missing_interpreter_reads_as_the_shell_status_126() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let (script, _) = fake_editor("bad-interpreter", "#!/nonexistent/cometix-interpreter\n");
        let editor = script.display().to_string();
        let frame = edit_prompt_with(&editor);
        let _ = std::fs::remove_file(&script);
        let expected = format!(
            "{} exited with code 126",
            crate::utils::ide::to_ide_display_name(Some(&editor))
        );
        assert!(frame.contains(&expected), "frame=\n{frame}");
    }

    /// CC `promptEditor.ts:74`: the read-back sits in the same `try`, so a
    /// file the editor removed gives `{ content: null }` and no message.
    #[cfg(unix)]
    #[test]
    fn a_failed_read_back_gives_no_message_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let (script, marker) = fake_editor("removing", "#!/bin/sh\n: > \"$0.ran\"\nrm -f \"$1\"\n");
        let frame = edit_prompt_with(&script.display().to_string());
        let ran = marker.exists();
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_file(&marker);
        assert!(ran, "the editor ran");
        assert!(frame.contains("no content"), "frame=\n{frame}");
    }
}
