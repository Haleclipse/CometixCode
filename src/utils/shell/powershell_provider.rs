//! PowerShell shell provider.
//!
//! Maps to: CC `utils/shell/powershellProvider.ts:1-123`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;

use super::shell_provider::{BuiltExecCommand, ShellProvider, ShellType};

/// PowerShell invocation flags + command. Shared by the provider's
/// `getSpawnArgs` and the hook spawn path in `hooks.ts`, so the flag set stays
/// in one place.
///
/// Maps to: CC `powershellProvider.ts:11-13` `buildPowerShellArgs(cmd)`.
pub fn build_powershell_args(cmd: &str) -> Vec<String> {
    ["-NoProfile", "-NonInteractive", "-Command", cmd]
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// Base64-encode a string as UTF-16LE for PowerShell's `-EncodedCommand`.
/// The output is `[A-Za-z0-9+/=]` only, so it survives any shell-quoting
/// layer, including the sandbox runtime's own quoting.
///
/// Maps to: CC `powershellProvider.ts:23-25` `encodePowerShellCommand`.
fn encode_powershell_command(ps_command: &str) -> String {
    let utf16le = ps_command
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<u8>>();
    base64::engine::general_purpose::STANDARD.encode(utf16le)
}

/// The object `createPowerShellProvider(shellPath)` returns
/// (`powershellProvider.ts:27-123`); `current_sandbox_tmp_dir` is its closure
/// variable `currentSandboxTmpDir`.
pub struct PowerShellProvider {
    shell_path: PathBuf,
    current_sandbox_tmp_dir: Mutex<Option<PathBuf>>,
}

impl std::fmt::Debug for PowerShellProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PowerShellProvider")
            .field("shell_path", &self.shell_path)
            .finish_non_exhaustive()
    }
}

/// Maps to: CC `powershellProvider.ts:27` `createPowerShellProvider(shellPath)`.
pub fn create_powershell_provider(shell_path: PathBuf) -> PowerShellProvider {
    PowerShellProvider {
        shell_path,
        current_sandbox_tmp_dir: Mutex::new(None),
    }
}

impl ShellProvider for PowerShellProvider {
    fn shell_type(&self) -> ShellType {
        ShellType::PowerShell
    }

    fn shell_path(&self) -> &Path {
        &self.shell_path
    }

    fn detached(&self) -> bool {
        false
    }

    /// Maps to: CC `powershellProvider.ts:35-97` `buildExecCommand`.
    fn build_exec_command(
        &self,
        command: &str,
        id: &str,
        sandbox_tmp_dir: Option<&Path>,
        use_sandbox: bool,
    ) -> std::io::Result<BuiltExecCommand> {
        // Stash sandboxTmpDir for getEnvironmentOverrides (mirrors bashProvider)
        let sandbox_tmp_dir = sandbox_tmp_dir.filter(|_| use_sandbox);
        *self
            .current_sandbox_tmp_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            sandbox_tmp_dir.map(Path::to_path_buf);

        // When sandboxed, tmpdir() is not writable — the sandbox only allows
        // writes to sandboxTmpDir. Put the cwd tracking file there so the
        // inner pwsh can actually write it. Only applies on Linux/macOS/WSL2;
        // on Windows native, sandbox is never enabled so this branch is dead.
        let cwd_file_path = match sandbox_tmp_dir {
            Some(sandbox_tmp_dir) => sandbox_tmp_dir.join(format!("claude-pwd-ps-{id}")),
            None => crate::utils::node_os::tmpdir().join(format!("claude-pwd-ps-{id}")),
        };
        let escaped_cwd_file_path = cwd_file_path.display().to_string().replace('\'', "''");
        // Exit-code capture: prefer $LASTEXITCODE when a native exe ran. On
        // PS 5.1, a native command that writes to stderr while the stream is
        // PS-redirected (e.g. `git push 2>&1`) sets $? = $false even when the
        // exe returned exit 0 — so `if (!$?)` reports a false positive.
        // $LASTEXITCODE is $null only when no native exe has run in the
        // session; in that case fall back to $? for cmdlet-only pipelines.
        // The statements are joined with `;`, so the location is recorded
        // whether or not the command succeeded.
        let cwd_tracking = format!(
            "\n; $_ec = if ($null -ne $LASTEXITCODE) {{ $LASTEXITCODE }} elseif ($?) {{ 0 }} else {{ 1 }}\n; (Get-Location).Path | Out-File -FilePath '{escaped_cwd_file_path}' -Encoding utf8 -NoNewline\n; exit $_ec"
        );
        let ps_command = format!("{command}{cwd_tracking}");

        // The sandbox wraps the returned command as `<binShell> -c '<cmd>'`,
        // with no way to inject -NoProfile -NonInteractive, so the sandboxed
        // command itself invokes pwsh with the full flag set; `Shell.ts`
        // passes /bin/sh as the sandbox's shell. -EncodedCommand, not
        // -Command: base64 has no characters a quoting layer can corrupt.
        // shellPath is POSIX-single-quoted so an install path with spaces
        // survives the inner `/bin/sh -c` word split. The non-sandbox path
        // returns the bare PS command; get_spawn_args adds the flags.
        let command_string = if use_sandbox {
            [
                format!(
                    "'{}'",
                    self.shell_path.display().to_string().replace('\'', "'\\''")
                ),
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-EncodedCommand".to_string(),
                encode_powershell_command(&ps_command),
            ]
            .join(" ")
        } else {
            ps_command
        };

        Ok(BuiltExecCommand {
            command_string,
            cwd_file_path,
        })
    }

    /// Maps to: CC `powershellProvider.ts:99-101` `getSpawnArgs`.
    fn get_spawn_args(&self, command_string: &str) -> Vec<String> {
        build_powershell_args(command_string)
    }

    /// Maps to: CC `powershellProvider.ts:103-121` `getEnvironmentOverrides`.
    /// Applied in order, so a later entry wins.
    fn get_environment_overrides(&self, _command: &str) -> Vec<(String, String)> {
        // Apply session env vars set via /env (child processes only, not the
        // REPL). Ordering: session vars FIRST so the sandbox TMPDIR below
        // can't be overridden by `/env TMPDIR=...`. bashProvider has these in
        // the opposite order, but sandbox isolation should win.
        let mut env = crate::utils::session_env_vars::get_session_env_vars()
            .into_iter()
            .collect::<Vec<_>>();
        let current = self
            .current_sandbox_tmp_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(sandbox_tmp_dir) = current.as_ref() {
            // PowerShell on Linux/macOS honors TMPDIR for
            // [System.IO.Path]::GetTempPath()
            let sandbox_tmp_dir = sandbox_tmp_dir.display().to_string();
            env.push(("TMPDIR".to_string(), sandbox_tmp_dir.clone()));
            env.push(("CLAUDE_CODE_TMPDIR".to_string(), sandbox_tmp_dir));
        }
        env
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    const TRAILER_PREFIX: &str = "\n; $_ec = if ($null -ne $LASTEXITCODE) { $LASTEXITCODE } elseif ($?) { 0 } else { 1 }\n; (Get-Location).Path | Out-File -FilePath '";
    const TRAILER_SUFFIX: &str = "' -Encoding utf8 -NoNewline\n; exit $_ec";

    /// CC `powershellProvider.ts:50-65,94,99-101`: unsandboxed, the command
    /// is the bare PS command plus the `;`-joined trailer, its cwd file is
    /// `claude-pwd-ps-<id>` under `os.tmpdir()` with `'` doubled inside the
    /// single-quoted literal, and the flags come from `buildPowerShellArgs`.
    #[test]
    fn unsandboxed_command_matches_official_trailer_and_spawn_args() {
        let provider = create_powershell_provider(PathBuf::from("/opt/pwsh"));
        let built = provider
            .build_exec_command("Write-Output 'hi'", "it's", None, false)
            .unwrap();
        let cwd_file_path = crate::utils::node_os::tmpdir().join("claude-pwd-ps-it's");
        let escaped = crate::utils::node_os::tmpdir()
            .join("claude-pwd-ps-it''s")
            .display()
            .to_string();

        assert_eq!(
            (
                built.clone(),
                provider.get_spawn_args(&built.command_string),
                provider.get_environment_overrides("Write-Output 'hi'"),
            ),
            (
                BuiltExecCommand {
                    command_string: format!(
                        "Write-Output 'hi'{TRAILER_PREFIX}{escaped}{TRAILER_SUFFIX}"
                    ),
                    cwd_file_path,
                },
                vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-Command".to_string(),
                    built.command_string.clone(),
                ],
                Vec::new(),
            )
        );
    }

    /// CC `powershellProvider.ts:50-53,86-94,115-119`: sandboxed, the cwd
    /// file lives in the sandbox temp directory, the command re-invokes the
    /// POSIX-quoted shell path with `-EncodedCommand` (UTF-16LE base64 of the
    /// trailed command), and the sandbox TMPDIR overrides a session `/env`
    /// TMPDIR because it comes after it.
    #[test]
    fn sandboxed_command_matches_official_encoded_invocation_and_tmpdir() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::session_env_vars::set_session_env_var("TMPDIR", "/session/tmp");
        let provider = create_powershell_provider(PathBuf::from("/opt/my tools/it's/pwsh"));
        let built = provider
            .build_exec_command(
                "Get-ChildItem",
                "0a1b",
                Some(Path::new("/tmp/claude-501")),
                true,
            )
            .unwrap();
        let overrides = provider.get_environment_overrides("Get-ChildItem");
        crate::utils::session_env_vars::delete_session_env_var("TMPDIR");

        let (invocation, encoded) = built
            .command_string
            .rsplit_once(' ')
            .expect("encoded command is the last word");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap()
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        assert_eq!(
            (
                built.cwd_file_path,
                invocation.to_string(),
                String::from_utf16(&decoded).unwrap(),
                overrides,
            ),
            (
                PathBuf::from("/tmp/claude-501/claude-pwd-ps-0a1b"),
                "'/opt/my tools/it'\\''s/pwsh' -NoProfile -NonInteractive -EncodedCommand"
                    .to_string(),
                format!(
                    "Get-ChildItem{TRAILER_PREFIX}/tmp/claude-501/claude-pwd-ps-0a1b{TRAILER_SUFFIX}"
                ),
                vec![
                    ("TMPDIR".to_string(), "/session/tmp".to_string()),
                    ("TMPDIR".to_string(), "/tmp/claude-501".to_string()),
                    (
                        "CLAUDE_CODE_TMPDIR".to_string(),
                        "/tmp/claude-501".to_string()
                    ),
                ],
            )
        );
    }
}
