//! Maps to: CC `types/logs.ts`.

use serde_json::Value;
use std::path::PathBuf;
use std::time::SystemTime;

/// Maps to: CC `types/logs.ts:19-53` `LogOption`: one session as the listing,
/// the picker, the preview and every resume path carry it. A lite log (from
/// the listing) has no messages and `is_lite`; a full one has the transcript
/// chain and the session-scoped metadata. `messages` are CC's
/// `SerializedMessage`s, deserialized by whoever consumes them.
/// `worktree_session` keeps CC's three states: absent (never entered),
/// `Some(Value::Null)` (exited), or the persisted worktree session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogOption {
    pub date: String,
    pub messages: Vec<Value>,
    pub full_path: Option<PathBuf>,
    pub value: i64,
    pub created: SystemTime,
    pub modified: SystemTime,
    pub first_prompt: String,
    pub message_count: usize,
    pub file_size: Option<u64>,
    pub is_sidechain: bool,
    pub is_lite: Option<bool>,
    pub session_id: Option<String>,
    pub team_name: Option<String>,
    pub agent_name: Option<String>,
    pub agent_color: Option<String>,
    pub agent_setting: Option<String>,
    pub is_teammate: Option<bool>,
    pub leaf_uuid: Option<String>,
    pub summary: Option<String>,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
    pub file_history_snapshots: Option<Vec<Value>>,
    pub attribution_snapshots: Option<Vec<Value>>,
    pub context_collapse_commits: Option<Vec<Value>>,
    pub context_collapse_snapshot: Option<Value>,
    pub git_branch: Option<String>,
    pub project_path: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_repository: Option<String>,
    pub mode: Option<String>,
    pub worktree_session: Option<Value>,
    pub content_replacements: Option<Vec<Value>>,
}

impl Default for LogOption {
    fn default() -> Self {
        Self {
            date: String::new(),
            messages: Vec::new(),
            full_path: None,
            value: 0,
            created: SystemTime::UNIX_EPOCH,
            modified: SystemTime::UNIX_EPOCH,
            first_prompt: String::new(),
            message_count: 0,
            file_size: None,
            is_sidechain: false,
            is_lite: None,
            session_id: None,
            team_name: None,
            agent_name: None,
            agent_color: None,
            agent_setting: None,
            is_teammate: None,
            leaf_uuid: None,
            summary: None,
            custom_title: None,
            tag: None,
            file_history_snapshots: None,
            attribution_snapshots: None,
            context_collapse_commits: None,
            context_collapse_snapshot: None,
            git_branch: None,
            project_path: None,
            pr_number: None,
            pr_url: None,
            pr_repository: None,
            mode: None,
            worktree_session: None,
            content_replacements: None,
        }
    }
}

/// Maps to: CC `types/logs.ts:319-330` `sortLogs`: newest `modified` first,
/// an equal `modified` broken by the newest `created`. The sort is stable,
/// like `Array.prototype.sort`.
pub fn sort_logs(logs: &mut [LogOption]) {
    logs.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.created.cmp(&a.created))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sort_logs_breaks_an_equal_modified_by_created_and_keeps_full_ties_in_order() {
        let log = |id: &str, modified: u64, created: u64| LogOption {
            session_id: Some(id.to_string()),
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(modified),
            created: SystemTime::UNIX_EPOCH + Duration::from_secs(created),
            ..LogOption::default()
        };
        let mut logs = vec![
            log("old", 10, 1),
            log("tie-first", 20, 5),
            log("same-modified-older", 30, 1),
            log("tie-second", 20, 5),
            log("same-modified-newer", 30, 2),
        ];

        sort_logs(&mut logs);

        assert_eq!(
            logs.iter()
                .map(|log| log.session_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "same-modified-newer",
                "same-modified-older",
                "tie-first",
                "tie-second",
                "old"
            ]
        );
    }
}
