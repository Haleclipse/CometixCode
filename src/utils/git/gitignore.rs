//! Gitignore helpers.
//!
//! Maps to: CC `utils/git/gitignore.ts`.

use std::path::Path;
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
