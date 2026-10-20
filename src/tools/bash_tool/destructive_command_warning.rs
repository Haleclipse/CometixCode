//! Maps to: CC `tools/BashTool/destructiveCommandWarning.ts`.
//! Informational warning strings only; these do not affect permission logic.
//! CC's patterns use JS `\b` / `\w`, which are ASCII, so they are written
//! `(?-u:\b)` / `[A-Za-z0-9_]` here.

use regex::Regex;
use std::sync::LazyLock;

struct DestructivePattern {
    pattern: LazyLock<Regex>,
    warning: &'static str,
}

macro_rules! destructive_pattern {
    ($regex:literal, $warning:literal) => {
        DestructivePattern {
            pattern: LazyLock::new(|| Regex::new($regex).expect("valid destructive regex")),
            warning: $warning,
        }
    };
}

static GIT_CLEAN_FORCE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)git\s+clean(?-u:\b)[^;&|\n]*-[a-zA-Z]*f").expect("valid git clean regex")
});
static GIT_CLEAN_DRY_RUN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)git\s+clean(?-u:\b)[^;&|\n]*(?:-[a-zA-Z]*n|--dry-run)")
        .expect("valid git clean dry-run regex")
});

static DESTRUCTIVE_PATTERNS: LazyLock<Vec<DestructivePattern>> = LazyLock::new(|| {
    vec![
        destructive_pattern!(
            r"(?-u:\b)git\s+reset\s+--hard(?-u:\b)",
            "Note: may discard uncommitted changes"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+push(?-u:\b)[^;&|\n]*[ \t](--force|--force-with-lease|-f)(?-u:\b)",
            "Note: may overwrite remote history"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+checkout\s+(--\s+)?\.[ \t]*($|[;&|\n])",
            "Note: may discard all working tree changes"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+restore\s+(--\s+)?\.[ \t]*($|[;&|\n])",
            "Note: may discard all working tree changes"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+stash[ \t]+(drop|clear)(?-u:\b)",
            "Note: may permanently remove stashed changes"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+branch\s+(-D[ \t]|--delete\s+--force|--force\s+--delete)(?-u:\b)",
            "Note: may force-delete a branch"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+(commit|push|merge)(?-u:\b)[^;&|\n]*--no-verify(?-u:\b)",
            "Note: may skip safety hooks"
        ),
        destructive_pattern!(
            r"(?-u:\b)git\s+commit(?-u:\b)[^;&|\n]*--amend(?-u:\b)",
            "Note: may rewrite the last commit"
        ),
        destructive_pattern!(
            r"(^|[;&|\n]\s*)rm\s+-[a-zA-Z]*[rR][a-zA-Z]*f|(^|[;&|\n]\s*)rm\s+-[a-zA-Z]*f[a-zA-Z]*[rR]",
            "Note: may recursively force-remove files"
        ),
        destructive_pattern!(
            r"(^|[;&|\n]\s*)rm\s+-[a-zA-Z]*[rR]",
            "Note: may recursively remove files"
        ),
        destructive_pattern!(
            r"(^|[;&|\n]\s*)rm\s+-[a-zA-Z]*f",
            "Note: may force-remove files"
        ),
        destructive_pattern!(
            r"(?i)(?-u:\b)(DROP|TRUNCATE)\s+(TABLE|DATABASE|SCHEMA)(?-u:\b)",
            "Note: may drop or truncate database objects"
        ),
        destructive_pattern!(
            r#"(?i)(?-u:\b)DELETE\s+FROM\s+[A-Za-z0-9_]+[ \t]*(;|"|'|\n|$)"#,
            "Note: may delete all rows from a database table"
        ),
        destructive_pattern!(
            r"(?-u:\b)kubectl\s+delete(?-u:\b)",
            "Note: may delete Kubernetes resources"
        ),
        destructive_pattern!(
            r"(?-u:\b)terraform\s+destroy(?-u:\b)",
            "Note: may destroy Terraform infrastructure"
        ),
    ]
});

/// Maps to CC `getDestructiveCommandWarning(command)`.
pub fn get_destructive_command_warning(command: &str) -> Option<&'static str> {
    if GIT_CLEAN_FORCE_RE.is_match(command) && !GIT_CLEAN_DRY_RUN_RE.is_match(command) {
        return Some("Note: may permanently delete untracked files");
    }
    DESTRUCTIVE_PATTERNS
        .iter()
        .find(|entry| entry.pattern.is_match(command))
        .map(|entry| entry.warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destructive_command_warnings_match_official_examples() {
        assert_eq!(
            get_destructive_command_warning("git reset --hard HEAD~1"),
            Some("Note: may discard uncommitted changes")
        );
        assert_eq!(
            get_destructive_command_warning("git push origin main --force-with-lease"),
            Some("Note: may overwrite remote history")
        );
        assert_eq!(
            get_destructive_command_warning("rm -rf target"),
            Some("Note: may recursively force-remove files")
        );
        assert_eq!(
            get_destructive_command_warning("DELETE FROM users;"),
            Some("Note: may delete all rows from a database table")
        );
        assert!(get_destructive_command_warning("git status").is_none());
    }

    /// JS `\b` / `\w` are ASCII: `é` before `git` is a word boundary and `é`
    /// ends a `\w+` table name. Expected values are CC 2.1.88's
    /// `getDestructiveCommandWarning` run under Bun.
    #[test]
    fn word_classes_are_ascii_as_official() {
        let cases = [
            (
                "\u{e9}git reset --hard",
                Some("Note: may discard uncommitted changes"),
            ),
            ("DELETE FROM t\u{e9}st;", None),
            (
                "DELETE FROM test;",
                Some("Note: may delete all rows from a database table"),
            ),
        ];
        assert_eq!(
            cases.map(|(command, _)| (command, get_destructive_command_warning(command))),
            cases
        );
    }
}
