//! Write-time secret guard for team-memory files.
//!
//! Maps to: CC `services/teamMemorySync/teamMemSecretGuard.ts`.

use std::path::Path;

/// Maps to CC `checkTeamMemSecrets(filePath, content)` (`:15-44`): under
/// `feature('TEAMMEM')`, on in the production build, content bound for a
/// team-memory path is scanned for secrets. The check is the path alone; it
/// does not ask whether team memory is enabled.
pub fn check_team_mem_secrets(file_path: &Path, content: &str) -> Result<(), String> {
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TeamMem,
    ) {
        if !crate::memdir::team_mem_paths::is_team_mem_path(file_path) {
            return Ok(());
        }
        let matches = super::secret_scanner::scan_for_secrets(content);
        if matches.is_empty() {
            return Ok(());
        }
        let labels = matches
            .iter()
            .map(|secret| secret.label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Content contains potential secrets ({labels}) and cannot be written to team memory. Team memory is shared with all repository collaborators. Remove the sensitive content and try again."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{FeatureOverrideGuard, TEST_ENV_LOCK};

    #[test]
    fn ordinary_project_files_are_not_scanned() {
        assert!(
            check_team_mem_secrets(
                Path::new("/tmp/not-team-memory.md"),
                &format!("ghp_{}", "a".repeat(36)),
            )
            .is_ok()
        );
    }

    /// `TEAMMEM` is on in the production build (SrcRef `scripts/build.ts:84`):
    /// a secret bound for team memory is refused in every audience.
    #[test]
    fn team_memory_write_is_blocked_with_official_copy() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let path = crate::memdir::team_mem_paths::get_team_mem_path().join("shared.md");
        let content = format!("safe\nghp_{}", "a".repeat(36));
        let error = check_team_mem_secrets(&path, &content).unwrap_err();
        assert_eq!(
            error,
            "Content contains potential secrets (GitHub PAT) and cannot be written to team memory. Team memory is shared with all repository collaborators. Remove the sensitive content and try again."
        );
    }

    /// Without the build feature the guard does not exist.
    #[test]
    fn team_memory_write_is_not_scanned_without_the_build_feature() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _team_mem = FeatureOverrideGuard::set(FeatureFlag::TeamMem, false);
        let path = crate::memdir::team_mem_paths::get_team_mem_path().join("shared.md");
        let content = format!("safe\nghp_{}", "a".repeat(36));
        assert!(check_team_mem_secrets(&path, &content).is_ok());
    }
}
