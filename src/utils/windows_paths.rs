//! Windows ↔ Git-Bash path conversion and shell discovery.
//!
//! Maps to: CC `utils/windowsPaths.ts:15-179` for the Bash execution path.

use crate::utils::process_env::JsTruthy;
use std::path::{Path, PathBuf};

/// Maps to CC `windowsPathToPosixPath`.
pub fn windows_path_to_posix_path(path: &str) -> String {
    if path.starts_with("\\\\") {
        return path.replace('\\', "/");
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        return format!("/{drive}{}", path[2..].replace('\\', "/"));
    }
    path.replace('\\', "/")
}

/// Maps to CC `posixPathToWindowsPath`.
pub fn posix_path_to_windows_path(path: &str) -> String {
    if path.starts_with("//") {
        return path.replace('/', "\\");
    }
    if let Some(rest) = path.strip_prefix("/cygdrive/") {
        let mut chars = rest.chars();
        if let Some(drive) = chars.next().filter(char::is_ascii_alphabetic) {
            let rest = chars.as_str();
            if rest.is_empty() || rest.starts_with('/') {
                let suffix = if rest.is_empty() { "\\" } else { rest };
                return format!(
                    "{}:{}",
                    drive.to_ascii_uppercase(),
                    suffix.replace('/', "\\")
                );
            }
        }
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = &path[2..];
        let suffix = if rest.is_empty() { "\\" } else { rest };
        return format!("{drive}:{}", suffix.replace('/', "\\"));
    }
    path.replace('/', "\\")
}

/// Check if a file or directory exists on Windows using the dir command.
///
/// Maps to: CC `windowsPaths.ts:15-22` `checkPathExists`. `dir "<path>"`
/// succeeds for an existing file or directory; the existence test is that
/// answer without the child process.
fn check_path_exists(path: &Path) -> bool {
    path.exists()
}

/// Find an executable using where.exe on Windows.
///
/// Maps to: CC `windowsPaths.ts:29-80` `findExecutable`.
fn find_executable(executable: &str) -> Option<PathBuf> {
    // For git, check common installation locations first
    if executable == "git" {
        // check 64 bit before 32 bit; intentionally not
        // `C:\Program Files\Git\mingw64\bin\git.exe`, the "raw" tools with no
        // environment setup
        for location in [
            r"C:\Program Files\Git\cmd\git.exe",
            r"C:\Program Files (x86)\Git\cmd\git.exe",
        ] {
            if check_path_exists(Path::new(location)) {
                return Some(PathBuf::from(location));
            }
        }
    }

    // Fall back to where.exe. CC `execSync_DEPRECATED` inherits process.env,
    // whose counterpart is the carrier, and throws on a non-zero exit, which
    // the catch turns into `null`.
    let mut where_exe = std::process::Command::new("where.exe");
    crate::utils::subprocess_env::apply_process_env_std(&mut where_exe);
    let output = where_exe.arg(executable).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let result = String::from_utf8_lossy(&output.stdout);

    // SECURITY: Filter out any results from the current directory to prevent
    // executing malicious git.bat/cmd/exe files. `getCwd()` and the resolved
    // candidate are compared lowercased, as JS strings (`:57-65`).
    let cwd = crate::utils::cwd::get_cwd()
        .display()
        .to_string()
        .to_lowercase();
    for candidate_path in result.trim().split("\r\n").filter(|path| !path.is_empty()) {
        // Normalize and compare paths to ensure we're not in current directory
        let normalized_path = crate::utils::fs_operations::native::resolve_path(
            Path::new("."),
            Path::new(candidate_path),
        )
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| candidate_path.to_string())
        .to_lowercase();
        let path_dir = crate::utils::fs_operations::native::dirname(Path::new(&normalized_path))
            .display()
            .to_string()
            .to_lowercase();

        // Skip if the executable is in the current working directory
        if path_dir == cwd
            || normalized_path.starts_with(&format!("{cwd}{}", std::path::MAIN_SEPARATOR))
        {
            crate::utils::debug::log_for_debugging(&format!(
                "Skipping potentially malicious executable in current directory: {candidate_path}"
            ));
            continue;
        }

        // Return the first valid path that's not in the current directory
        return Some(PathBuf::from(candidate_path));
    }
    None
}

/// If Windows, set the SHELL environment variable to git-bash path.
/// This is used by BashTool and Shell.ts for user shell commands.
/// COMSPEC is left unchanged for system process execution.
///
/// Maps to: CC `windowsPaths.ts:87-93` `setShellIfWindows`, called once at
/// startup (`entrypoints/init.ts:186`). The write goes to the `process_env`
/// carrier, which every spawn applies.
pub fn set_shell_if_windows() {
    if crate::utils::platform::get_platform() == crate::utils::platform::Platform::Windows {
        let git_bash_path = find_git_bash_path();
        crate::utils::process_env::set("SHELL", &git_bash_path);
        crate::utils::debug::log_for_debugging(&format!(
            "Using bash path: \"{}\"",
            git_bash_path.display()
        ));
    }
}

/// Find the path where `bash.exe` included with git-bash exists, exiting the
/// process if not found.
///
/// Maps to: CC `windowsPaths.ts:98-125` `findGitBashPath`, memoized: the
/// first call decides, so the current-directory filter in [`find_executable`]
/// reads `getCwd()` once, at startup. `console.error` + `process.exit(1)` is
/// `eprintln!` + `exit_process(1)`.
pub fn find_git_bash_path() -> PathBuf {
    static GIT_BASH_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    GIT_BASH_PATH
        .get_or_init(|| {
            if let Some(path) = crate::utils::process_env::var_os("CLAUDE_CODE_GIT_BASH_PATH")
                .as_deref()
                .truthy()
            {
                let path = PathBuf::from(path);
                if check_path_exists(&path) {
                    return path;
                }
                eprintln!(
                    "Claude Code was unable to find CLAUDE_CODE_GIT_BASH_PATH path \"{}\"",
                    path.display()
                );
                crate::utils::cleanup_registry::exit_process(1);
            }

            if let Some(git_path) = find_executable("git") {
                // `pathWin32.join(gitPath, '..', '..', 'bin', 'bash.exe')`
                let bash_path = crate::utils::fs_operations::native::join_paths(&[
                    &git_path,
                    Path::new(".."),
                    Path::new(".."),
                    Path::new("bin"),
                    Path::new("bash.exe"),
                ]);
                if check_path_exists(&bash_path) {
                    return bash_path;
                }
            }

            eprintln!(
                "Claude Code on Windows requires git-bash (https://git-scm.com/downloads/win). If installed but not in PATH, set environment variable pointing to your bash.exe, similar to: CLAUDE_CODE_GIT_BASH_PATH=C:\\Program Files\\Git\\bin\\bash.exe"
            );
            crate::utils::cleanup_registry::exit_process(1);
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// Two existing files to name in `CLAUDE_CODE_GIT_BASH_PATH`.
    fn bash_stand_ins() -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "cometix-git-bash-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let [first, second] = ["first-bash.exe", "second-bash.exe"].map(|name| {
            let path = root.join(name);
            std::fs::write(&path, "").unwrap();
            path
        });
        (root, first, second)
    }

    /// CC `findGitBashPath` is `memoize`d (`windowsPaths.ts:98`): the first
    /// answer stands for the session, so the lookup, and the
    /// current-directory filter inside it, runs once.
    #[test]
    fn find_git_bash_path_matches_official_memoized_first_answer() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let (root, first, second) = bash_stand_ins();
        let answer = |path: &Path| {
            let _path = EnvVarGuard::set("CLAUDE_CODE_GIT_BASH_PATH", path);
            find_git_bash_path()
        };
        let observed = (answer(&first), answer(&second));
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(observed, (first.clone(), first));
    }

    /// CC `setShellIfWindows` (`windowsPaths.ts:87-93`, run at `init.ts:186`)
    /// writes git-bash to `SHELL`; `findSuitableShell` (`Shell.ts:91-121`)
    /// then picks it like any executable bash `SHELL`, so later shell lookups
    /// read it instead of searching again.
    #[cfg(windows)]
    #[test]
    fn set_shell_if_windows_matches_official_shell_for_find_suitable_shell() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let (root, bash, _) = bash_stand_ins();
        let _path = EnvVarGuard::set("CLAUDE_CODE_GIT_BASH_PATH", &bash);
        let _shell = EnvVarGuard::preserve("SHELL");
        let _override = EnvVarGuard::unset("CLAUDE_CODE_SHELL");

        set_shell_if_windows();
        let observed = (
            crate::utils::process_env::var_os("SHELL").map(PathBuf::from),
            crate::utils::shell::find_suitable_shell(),
        );
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(observed, (Some(bash.clone()), Ok(bash)));
    }

    #[test]
    fn windows_and_posix_path_conversions_match_official_examples() {
        assert_eq!(windows_path_to_posix_path(r"C:\Users\foo"), "/c/Users/foo");
        assert_eq!(
            windows_path_to_posix_path(r"\\server\share"),
            "//server/share"
        );
        assert_eq!(posix_path_to_windows_path("/c/Users/foo"), r"C:\Users\foo");
        assert_eq!(posix_path_to_windows_path("/cygdrive/d/work"), r"D:\work");
    }
}
