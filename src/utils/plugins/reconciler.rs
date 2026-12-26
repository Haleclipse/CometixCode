//! Maps to: CC `utils/plugins/reconciler.ts`: makes `known_marketplaces.json`
//! consistent with the marketplaces declared in settings.
//!
//! Two layers: `diff_marketplaces` compares (reading `.git` to canonicalize
//! worktree paths), `reconcile_marketplaces` diffs and installs (idempotent,
//! additive: it never deletes).

use super::marketplace_manager::{KnownMarketplacesConfig, get_declared_marketplaces};
use crate::utils::debug::log_for_debugging;
use crate::utils::fs_operations::path::SugarPath as _;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Maps to: CC `reconciler.ts:34-38` `MarketplaceDiff['sourceChanged'][number]`.
#[derive(Clone, Debug, PartialEq)]
pub struct MarketplaceSourceChange {
    pub name: String,
    pub declared_source: Value,
    pub materialized_source: Value,
}

/// Maps to: CC `reconciler.ts:30-41` `MarketplaceDiff`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarketplaceDiff {
    /// Declared in settings, absent from known_marketplaces.json.
    pub missing: Vec<String>,
    /// Present in both, but the settings source differs (settings wins).
    pub source_changed: Vec<MarketplaceSourceChange>,
    /// Present in both, sources match.
    pub up_to_date: Vec<String>,
}

/// Maps to: CC `reconciler.ts:50-83` `diffMarketplaces(declared, materialized, opts)`:
/// relative directory/file paths in `declared` are resolved first, so project
/// settings' `./path` matches the JSON's absolute path. Walked in
/// `Object.entries` order (integer-like names first).
pub fn diff_marketplaces(
    declared: &serde_json::Map<String, Value>,
    materialized: &KnownMarketplacesConfig,
    project_root: Option<&Path>,
) -> MarketplaceDiff {
    let mut diff = MarketplaceDiff::default();
    for (name, intent) in crate::utils::process_env::ecmascript_object_entries(declared) {
        let state = materialized
            .get(name)
            .filter(|state| crate::utils::zod::js_to_boolean(state));
        let normalized_intent = normalize_source(&intent["source"], project_root);

        match state {
            None => diff.missing.push(name.to_string()),
            // Fallback: presence suffices. The declared source is only a
            // default for the missing branch; comparing would re-clone over
            // whatever seed, prior install or mirror materialized.
            Some(_) if crate::utils::zod::js_to_boolean(&intent["sourceIsFallback"]) => {
                diff.up_to_date.push(name.to_string())
            }
            // lodash `isEqual`: deep, key-order-insensitive equality.
            Some(state) if normalized_intent != state["source"] => {
                diff.source_changed.push(MarketplaceSourceChange {
                    name: name.to_string(),
                    declared_source: normalized_intent,
                    materialized_source: state["source"].clone(),
                })
            }
            Some(_) => diff.up_to_date.push(name.to_string()),
        }
    }
    diff
}

/// Maps to: CC `reconciler.ts:91-100` `ReconcileProgressEvent`.
#[derive(Clone, Debug, PartialEq)]
pub enum ReconcileProgressEvent {
    Installing {
        name: String,
        /// `install` or `update`.
        action: &'static str,
        index: usize,
        total: usize,
    },
    Installed {
        name: String,
        already_materialized: bool,
    },
    Failed {
        name: String,
        error: String,
    },
}

/// Maps to: CC `reconciler.ts:85-89` `ReconcileOptions`.
#[derive(Default)]
pub struct ReconcileOptions<'a> {
    /// Skip a declared marketplace. Used by zip-cache mode for unsupported
    /// source types.
    pub skip: Option<&'a (dyn Fn(&str, &Value) -> bool + Send + Sync)>,
    pub on_progress: Option<&'a (dyn Fn(ReconcileProgressEvent) + Send + Sync)>,
}

/// Maps to: CC `reconciler.ts:105` `ReconcileResult['failed'][number]`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReconcileFailure {
    pub name: String,
    pub error: String,
}

/// Maps to: CC `reconciler.ts:102-108` `ReconcileResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReconcileResult {
    pub installed: Vec<String>,
    pub updated: Vec<String>,
    pub failed: Vec<ReconcileFailure>,
    pub up_to_date: Vec<String>,
    pub skipped: Vec<String>,
}

/// Maps to: CC `reconciler.ts:114-234` `reconcileMarketplaces(opts)`. Does not
/// touch AppState.
pub async fn reconcile_marketplaces(opts: ReconcileOptions<'_>) -> ReconcileResult {
    let declared = get_declared_marketplaces();
    if declared.is_empty() {
        return ReconcileResult::default();
    }

    let materialized = match super::marketplace_manager::load_known_marketplaces_config().await {
        Ok(materialized) => materialized,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            KnownMarketplacesConfig::new()
        }
    };

    let original_cwd = crate::bootstrap::state::get_original_cwd();
    let diff = diff_marketplaces(&declared, &materialized, Some(&original_cwd));

    struct WorkItem {
        name: String,
        source: Value,
        action: &'static str,
    }
    let work = diff
        .missing
        .iter()
        .map(|name| WorkItem {
            name: name.clone(),
            source: normalize_source(&declared[name]["source"], None),
            action: "install",
        })
        .chain(diff.source_changed.iter().map(|change| WorkItem {
            name: change.name.clone(),
            source: change.declared_source.clone(),
            action: "update",
        }))
        .collect::<Vec<_>>();

    let mut skipped = Vec::new();
    let mut to_process = Vec::new();
    for item in work {
        if opts.skip.is_some_and(|skip| skip(&item.name, &item.source)) {
            skipped.push(item.name);
            continue;
        }
        // A sourceChanged local-path entry whose declared path does not exist
        // keeps its materialized entry: addMarketplaceSource would fail
        // anyway. Missing entries are not skipped; the user should see the
        // error.
        if item.action == "update"
            && super::schemas::is_local_marketplace_source(&item.source)
            && !crate::utils::file::path_exists(Path::new(
                item.source["path"].as_str().unwrap_or_default(),
            ))
            .await
        {
            log_for_debugging(&format!(
                "[reconcile] '{}' declared path does not exist; keeping materialized entry",
                item.name
            ));
            skipped.push(item.name);
            continue;
        }
        to_process.push(item);
    }

    if to_process.is_empty() {
        return ReconcileResult {
            up_to_date: diff.up_to_date,
            skipped,
            ..ReconcileResult::default()
        };
    }

    log_for_debugging(&format!(
        "[reconcile] {} marketplace(s): {}",
        to_process.len(),
        to_process
            .iter()
            .map(|item| format!("{}({})", item.name, item.action))
            .collect::<Vec<_>>()
            .join(", ")
    ));

    let mut installed = Vec::new();
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    let total = to_process.len();
    for (
        index,
        WorkItem {
            name,
            source,
            action,
        },
    ) in to_process.into_iter().enumerate()
    {
        if let Some(on_progress) = opts.on_progress {
            on_progress(ReconcileProgressEvent::Installing {
                name: name.clone(),
                action,
                index: index + 1,
                total,
            });
        }
        // addMarketplaceSource is source-idempotent: the same source returns
        // alreadyMaterialized without cloning; a changed source clones and
        // overwrites the old JSON entry.
        match super::marketplace_manager::add_marketplace_source(&source, None).await {
            Ok(result) => {
                if action == "install" {
                    installed.push(name.clone());
                } else {
                    updated.push(name.clone());
                }
                if let Some(on_progress) = opts.on_progress {
                    on_progress(ReconcileProgressEvent::Installed {
                        name,
                        already_materialized: result.already_materialized,
                    });
                }
            }
            Err(error) => {
                let message = error.to_string();
                failed.push(ReconcileFailure {
                    name: name.clone(),
                    error: message.clone(),
                });
                if let Some(on_progress) = opts.on_progress {
                    on_progress(ReconcileProgressEvent::Failed {
                        name,
                        error: message,
                    });
                }
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            }
        }
    }

    ReconcileResult {
        installed,
        updated,
        failed,
        up_to_date: diff.up_to_date,
        skipped,
    }
}

/// Maps to: CC `reconciler.ts:249-265` `normalizeSource(source, projectRoot)`: a relative directory
/// or file path resolves against the main checkout of the project's git
/// repository (stable across worktrees), else against the project root.
fn normalize_source(source: &Value, project_root: Option<&Path>) -> Value {
    let relative_path = matches!(source["source"].as_str(), Some("directory" | "file"))
        .then(|| source["path"].as_str())
        .flatten()
        .filter(|path| !crate::utils::fs_operations::native::is_absolute(Path::new(path)));
    let Some(path) = relative_path else {
        return source.clone();
    };
    let base = project_root
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::bootstrap::state::get_original_cwd);
    let root: PathBuf = crate::utils::git::find_canonical_git_root(&base).unwrap_or(base);
    let mut normalized = source.clone();
    normalized["path"] = Value::String(
        Path::new(path)
            .absolutize_with(root)
            .to_string_lossy()
            .into_owned(),
    );
    normalized
}

// POSIX paths: `/root/project` is absolute only there.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diff_sorts_declared_marketplaces_into_missing_changed_and_up_to_date() {
        let declared = json!({
            "new": {"source": {"source": "github", "repo": "a/new"}},
            "same": {"source": {"repo": "a/same", "source": "github"}},
            "moved": {"source": {"source": "github", "repo": "a/moved2"}},
            "fallback": {"source": {"source": "github", "repo": "x/y"}, "sourceIsFallback": true},
            "local": {"source": {"source": "directory", "path": "./mkt"}},
        });
        let materialized = json!({
            "same": {"source": {"source": "github", "repo": "a/same"}},
            "moved": {"source": {"source": "github", "repo": "a/moved"}},
            "fallback": {"source": {"source": "git", "url": "https://elsewhere"}},
            "local": {"source": {"source": "directory", "path": "/root/project/mkt"}},
        });
        let diff = diff_marketplaces(
            declared.as_object().unwrap(),
            materialized.as_object().unwrap(),
            Some(Path::new("/root/project")),
        );
        assert_eq!(diff.missing, ["new"]);
        assert_eq!(
            diff.source_changed
                .iter()
                .map(|change| change.name.as_str())
                .collect::<Vec<_>>(),
            ["moved"]
        );
        assert_eq!(diff.up_to_date, ["same", "fallback", "local"]);
    }
}
