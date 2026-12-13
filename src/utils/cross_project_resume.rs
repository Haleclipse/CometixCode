//! Maps to: CC `utils/crossProjectResume.ts`.

use crate::types::logs::LogOption;
use crate::utils::bash::shell_quote::quote;
use crate::utils::process_env::JsTruthy;
use crate::utils::session_storage::get_session_id_from_log;

/// Rust enum projection of CC `CrossProjectResumeResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrossProjectResumeResult {
    SameProject,
    SameRepoWorktree {
        project_path: String,
    },
    DifferentProject {
        project_path: String,
        command: String,
    },
}

/// Maps to: CC `utils/crossProjectResume.ts:30-75` `checkCrossProjectResume`.
/// The `USER_TYPE !== 'ant'` staged-rollout gate is the build audience: an
/// external build treats even a same-repo worktree as another project and
/// prints a `cd ... && claude --resume ...`.
pub fn check_cross_project_resume(
    log: &LogOption,
    show_all_projects: bool,
    worktree_paths: &[String],
) -> CrossProjectResumeResult {
    let current_cwd = crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string();
    let Some(project_path) = log.project_path.as_deref().truthy() else {
        return CrossProjectResumeResult::SameProject;
    };
    if !show_all_projects || project_path == current_cwd {
        return CrossProjectResumeResult::SameProject;
    }

    let is_same_repo = crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    ) && worktree_paths.iter().any(|worktree| {
        project_path == worktree
            || project_path.starts_with(&format!("{worktree}{}", std::path::MAIN_SEPARATOR))
    });
    if is_same_repo {
        return CrossProjectResumeResult::SameRepoWorktree {
            project_path: project_path.to_string(),
        };
    }

    // The template literal prints a missing session ID as `undefined`.
    let session_id = get_session_id_from_log(log).unwrap_or_else(|| "undefined".to_string());
    CrossProjectResumeResult::DifferentProject {
        project_path: project_path.to_string(),
        command: format!(
            "cd {} && claude --resume {session_id}",
            quote(&[project_path])
        ),
    }
}
