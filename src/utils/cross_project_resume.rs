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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::{BuildAudience, InternalCapability, has_internal_capability};
    use crate::utils::test_env::{AudienceOverrideGuard, PinnedProjectDir, audience_tests};

    fn listed(project_path: &str) -> LogOption {
        LogOption {
            session_id: Some("abc".to_string()),
            project_path: Some(project_path.to_string()),
            ..LogOption::default()
        }
    }

    audience_tests!(
        #[test]
        fn check_cross_project_resume_matches_official_worktree_gate_and_command
    );

    fn check_cross_project_resume_matches_official_worktree_gate_and_command(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _project = PinnedProjectDir::at("/repo");
        let worktrees = ["/repo".to_string(), "/repo-wt".to_string()];

        let in_worktree = check_cross_project_resume(&listed("/repo-wt/subdir"), true, &worktrees);
        if has_internal_capability(InternalCapability::Ui) {
            assert_eq!(
                in_worktree,
                CrossProjectResumeResult::SameRepoWorktree {
                    project_path: "/repo-wt/subdir".to_string(),
                }
            );
        } else {
            assert_eq!(
                in_worktree,
                CrossProjectResumeResult::DifferentProject {
                    project_path: "/repo-wt/subdir".to_string(),
                    command: "cd /repo-wt/subdir && claude --resume abc".to_string(),
                }
            );
        }

        // `startsWith(wt + sep)` compares strings, not path components: a
        // worktree path ending in a separator never matches.
        assert_eq!(
            check_cross_project_resume(
                &listed("/repo-wt/subdir"),
                true,
                &["/repo-wt/".to_string()]
            ),
            CrossProjectResumeResult::DifferentProject {
                project_path: "/repo-wt/subdir".to_string(),
                command: "cd /repo-wt/subdir && claude --resume abc".to_string(),
            }
        );
        assert_eq!(
            check_cross_project_resume(&listed("/other project"), true, &["/repo".to_string()]),
            CrossProjectResumeResult::DifferentProject {
                project_path: "/other project".to_string(),
                command: "cd '/other project' && claude --resume abc".to_string(),
            }
        );
        // A template literal prints a missing session ID as `undefined`.
        let without_id = LogOption {
            session_id: None,
            ..listed("/other")
        };
        assert_eq!(
            check_cross_project_resume(&without_id, true, &["/repo".to_string()]),
            CrossProjectResumeResult::DifferentProject {
                project_path: "/other".to_string(),
                command: "cd /other && claude --resume undefined".to_string(),
            }
        );
        for same in [
            check_cross_project_resume(&listed("/other"), false, &worktrees),
            check_cross_project_resume(&listed(""), true, &worktrees),
            check_cross_project_resume(&listed("/repo"), true, &worktrees),
        ] {
            assert_eq!(same, CrossProjectResumeResult::SameProject);
        }
    }
}
