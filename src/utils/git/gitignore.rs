//! Gitignore helpers.
//!
//! Maps to: CC `utils/git/gitignore.ts`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Maps to: CC `utils/git/gitignore.ts#isPathGitignored`.
pub fn is_path_gitignored(file_path: &Path, cwd: &Path) -> bool {
    let file_path = file_path.to_string_lossy();
    crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd(
        "git",
        &["check-ignore", file_path.as_ref()],
        Duration::from_secs(10 * 60),
        Some(cwd),
        false,
    )
    .code
        == 0
}

/// Maps to: CC `utils/git/gitignore.ts:43-45` `getGlobalGitignorePath`:
/// `.config/git/ignore` under the home directory.
pub fn get_global_gitignore_path() -> PathBuf {
    crate::utils::node_os::homedir()
        .join(".config")
        .join("git")
        .join("ignore")
}

/// Maps to: CC `utils/git/gitignore.ts:47-99` `addFileGlobRuleToGitignore`:
/// inside a git repository, adds `**/<filename>` to the global gitignore
/// unless git already ignores the file (a directory pattern, ending in `/`,
/// is checked with a sample file inside it) or the entry is already there.
/// Errors are logged in Node's wording, as CC's
/// `catch (error) { logError(error) }`. A missing home directory panics in
/// `homedir()`, where CC's `os.homedir()` throws into that catch.
pub fn add_file_glob_rule_to_gitignore(filename: &str, cwd: &Path) {
    use crate::utils::errors::format_native_file_error;
    let result = (|| -> Result<(), String> {
        if !crate::utils::git::dir_is_in_git_repo(cwd) {
            return Ok(());
        }

        // First check if the pattern is already ignored by any gitignore file
        // (including global).
        let gitignore_entry = format!("**/{filename}");
        let test_path = if filename.ends_with('/') {
            format!("{filename}sample-file.txt")
        } else {
            filename.to_string()
        };
        if is_path_gitignored(Path::new(&test_path), cwd) {
            return Ok(());
        }

        let global_gitignore_path = get_global_gitignore_path();
        let config_git_dir = crate::utils::fs_operations::native::dirname(&global_gitignore_path);
        std::fs::create_dir_all(&config_git_dir)
            .map_err(|error| format_native_file_error(&error, "mkdir", Some(&config_git_dir)))?;

        // CC's inner try covers both the read and the append: ENOENT from
        // either creates the file with the entry.
        let appended = std::fs::read(&global_gitignore_path).and_then(|content| {
            // `readFile(..., { encoding: 'utf-8' })` decodes lossily.
            if String::from_utf8_lossy(&content).contains(&gitignore_entry) {
                return Ok(());
            }
            // `appendFile` opens with flag `'a'`, which creates the file.
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&global_gitignore_path)?
                .write_all(format!("\n{gitignore_entry}\n").as_bytes())
        });
        match appended {
            Ok(()) => Ok(()),
            Err(error) if crate::utils::errors::io_errno_code(&error) == Some("ENOENT") => {
                std::fs::write(&global_gitignore_path, format!("{gitignore_entry}\n")).map_err(
                    |error| format_native_file_error(&error, "open", Some(&global_gitignore_path)),
                )
            }
            Err(error) => Err(format_native_file_error(
                &error,
                "open",
                Some(&global_gitignore_path),
            )),
        }
    })();
    if let Err(error) = result {
        crate::utils::log::log_error(crate::utils::log::LogError::new(error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, HOME_VAR, TEST_ENV_LOCK, TempProjectDir};

    fn git(cwd: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn adds_the_glob_once_and_only_inside_a_repository_that_does_not_ignore_it() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = TempProjectDir::with_files(&[]);
        let home = root.path().join("home");
        let repo = root.path().join("repo");
        let outside = root.path().join("outside");
        for dir in [&home, &repo, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let _home = EnvVarGuard::set(HOME_VAR, &home);
        git(&repo, &["init", "-q"]);
        let global = home.join(".config/git/ignore");
        let filename = ".claude/settings.local.json";

        add_file_glob_rule_to_gitignore(filename, &outside);
        assert!(!global.exists());

        add_file_glob_rule_to_gitignore(filename, &repo);
        assert_eq!(
            std::fs::read_to_string(&global).unwrap(),
            "**/.claude/settings.local.json\n"
        );
        add_file_glob_rule_to_gitignore(filename, &repo);
        assert_eq!(
            std::fs::read_to_string(&global).unwrap(),
            "**/.claude/settings.local.json\n"
        );

        // A pattern the repository already ignores is not added.
        std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
        add_file_glob_rule_to_gitignore("build/", &repo);
        assert!(
            !std::fs::read_to_string(&global)
                .unwrap()
                .contains("**/build/")
        );

        add_file_glob_rule_to_gitignore("other.json", &repo);
        assert_eq!(
            std::fs::read_to_string(&global).unwrap(),
            "**/.claude/settings.local.json\n\n**/other.json\n"
        );
    }
}
