//! Maps to: CC `utils/listSessionsImpl.ts`, for `listCandidates` and
//! `Candidate`, which auto-dream's session gate reads. The rest of the file
//! (the SDK's `listSessions`) is not ported.

use std::path::{Path, PathBuf};

/// Maps to: CC `listSessionsImpl.ts:156-162` `Candidate`.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub session_id: String,
    pub file_path: PathBuf,
    /// `stat(...).mtime.getTime()`: epoch milliseconds, rounded as Node's
    /// `Stats.mtime` rounds `mtimeMs`; 0 when not stat'ed.
    pub mtime: f64,
    pub project_path: Option<String>,
}

/// Maps to: CC `listSessionsImpl.ts:169-198` `listCandidates`: the session
/// transcripts directly in `project_dir` (`<uuid>.jsonl`, so no
/// `agent-*.jsonl`), in `readdir`'s order, each stat'ed for its mtime when
/// `do_stat`. A directory that cannot be read lists none; a file whose stat
/// fails is left out.
pub async fn list_candidates(
    project_dir: &Path,
    do_stat: bool,
    project_path: Option<&str>,
) -> Vec<Candidate> {
    let Ok(entries) = crate::utils::fs_operations::readdir(project_dir).await else {
        return Vec::new();
    };

    // `Promise.all(names.map(async ...))`: the stats run together, the
    // results keep the names' order.
    let results = futures::future::join_all(entries.into_iter().map(|entry| async move {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stem = name.strip_suffix(".jsonl")?;
        if !crate::utils::session_storage::validate_uuid(stem) {
            return None;
        }
        let file_path = project_dir.join(&name);
        let mtime = if do_stat {
            let stats = crate::utils::fs_operations::get_fs_implementation()
                .stat(&file_path)
                .await
                .ok()?;
            crate::utils::fs_operations::date_from_ms(stats.mtime_ms)
        } else {
            0.0
        };
        Some(Candidate {
            session_id: stem.to_string(),
            file_path,
            mtime,
            project_path: project_path.map(str::to_owned),
        })
    }))
    .await;

    results.into_iter().flatten().collect()
}
