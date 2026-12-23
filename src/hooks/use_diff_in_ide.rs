//! Maps to: CC `hooks/useDiffInIDE.ts`.

use crate::components::permissions::file_permission_dialog::permission_options::PermissionOption;
use crate::components::permissions::file_permission_dialog::{
    IDEDiffConfig, IDEDiffEditMode, IDEDiffFileEdit, file_permission_basename,
};
use crate::services::mcp::client::call_ide_rpc;
use crate::services::mcp::types::{ConnectedMcpServer, McpServerConnection};
use crate::tool::AbortController;
use crate::tools::file_edit_tool::types::FileEdit;
use crate::tools::file_edit_tool::utils::{get_edits_for_patch, get_patch_for_edits};
use crate::utils::ide::{
    get_connected_ide_client, get_connected_ide_name, has_access_to_ide_extension_diff_feature,
};
use crate::utils::log::{LogError, log_error};
use crate::utils::process_env::JsTruthy as _;
use crate::utils::process_runtime::run_to_end;
use iocraft::prelude::*;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What [`use_diff_in_ide`] returns.
#[derive(Clone)]
pub struct UseDiffInIdeResult {
    pub showing_diff_in_ide: bool,
    pub ide_name: String,
    decision: State<Option<(PermissionOption, Vec<IDEDiffFileEdit>)>>,
    tab_name: String,
    ide_client: Option<ConnectedMcpServer>,
}

impl UseDiffInIdeResult {
    /// CC's call of `onChange`: what was decided in the editor, once, with the
    /// edits as they were left there.
    pub fn take_decision(&self) -> Option<(PermissionOption, Vec<IDEDiffFileEdit>)> {
        let mut decision = self.decision;
        let taken = decision.read().clone();
        if taken.is_some() {
            decision.set(None);
        }
        taken
    }

    /// Maps to: CC the returned `closeTabInIDE` (`:151-159`).
    pub fn close_tab_in_ide(&self) {
        if let Some(ide_client) = self.ide_client.clone() {
            drop(run_to_end(close_tab_in_ide(
                self.tab_name.clone(),
                ide_client,
            )));
        }
    }
}

/// Maps to: CC `useDiffInIDE` (`:46-164`): with an IDE connected, and
/// `diffTool` left at `auto`, the edits are opened there as a diff, and what is
/// decided there answers for the dialog. An error leaves it to the dialog.
///
/// `config` is `None` in a dialog without `ideDiffSupport`. CC runs this for
/// one too, on an empty path, which only fails and is logged.
pub fn use_diff_in_ide(
    hooks: &mut Hooks,
    mcp_clients: &[McpServerConnection],
    config: Option<&IDEDiffConfig>,
    abort_controller: Option<&AbortController>,
) -> UseDiffInIdeResult {
    let mut has_error = hooks.use_state(|| false);
    let mut decision = hooks.use_state(|| None);
    let sha = hooks.use_const(|| uuid::Uuid::new_v4().to_string()[..6].to_string());
    let file_path = config.map_or("", |config| config.file_path.as_str());
    let tab_name = format!(
        "✻ [Claude Code] {} ({sha}) ⧉",
        file_permission_basename(file_path)
    );
    let is_auto = hooks.use_const(|| {
        crate::utils::config::load_global_config()
            .diff_tool
            .as_deref()
            .unwrap_or("auto")
            == "auto"
    });
    let should_show_diff_in_ide = config.is_some()
        && has_access_to_ide_extension_diff_feature(mcp_clients)
        && is_auto
        && !file_path.ends_with(".ipynb");
    let ide_client = get_connected_ide_client(mcp_clients).cloned();

    // CC `showDiff` (`:77-148`), run once mounted. Unmounted, it no longer
    // answers for the dialog, but what is open in the editor is still seen to.
    hooks.use_future({
        let shown = config
            .filter(|_| should_show_diff_in_ide)
            .cloned()
            .zip(ide_client.clone());
        let abort_controller = abort_controller.cloned();
        let tab_name = tab_name.clone();
        async move {
            let Some((config, ide_client)) = shown else {
                return;
            };
            let edits: Vec<FileEdit> = config
                .edits
                .iter()
                .map(|edit| FileEdit {
                    old_string: edit.old_string.clone(),
                    new_string: edit.new_string.clone(),
                    replace_all: edit.replace_all.unwrap_or(false),
                })
                .collect();
            let shown = run_to_end(show_diff_in_ide(
                config.file_path,
                edits,
                ide_client.clone(),
                tab_name.clone(),
                abort_controller,
            ));
            let shown = match shown.await {
                Ok(shown) => shown,
                Err(error) => Err(error.into()),
            };
            let DiffContents {
                old_content,
                new_content,
            } = match shown {
                Ok(contents) => contents,
                Err(error) => {
                    log_error(LogError::new(error.to_string()));
                    has_error.set(true);
                    return;
                }
            };
            let is_single = config.edit_mode != Some(IDEDiffEditMode::Multiple);
            let new_edits = compute_edits_from_contents(&old_content, &new_content, is_single);
            if new_edits.is_empty() {
                // "No changes -- edit was rejected (eg. reverted)".
                let _ = run_to_end(close_tab_in_ide(tab_name, ide_client)).await;
                decision.set(Some((PermissionOption::Reject, config.edits)));
            } else {
                let new_edits = new_edits
                    .into_iter()
                    .map(|edit| IDEDiffFileEdit {
                        old_string: edit.old_string,
                        new_string: edit.new_string,
                        replace_all: Some(edit.replace_all),
                    })
                    .collect();
                decision.set(Some((PermissionOption::AcceptOnce, new_edits)));
            }
        }
    });

    UseDiffInIdeResult {
        showing_diff_in_ide: should_show_diff_in_ide && !has_error.get(),
        ide_name: get_connected_ide_name(mcp_clients).unwrap_or_else(|| "IDE".to_string()),
        decision,
        tab_name,
        ide_client,
    }
}

/// Maps to: CC `computeEditsFromContents` (`:170-200`): "This is necessary to
/// apply any edits the user may have made to the new contents."
pub fn compute_edits_from_contents(
    old_content: &str,
    new_content: &str,
    single_hunk: bool,
) -> Vec<FileEdit> {
    let patch = crate::utils::diff::get_patch_from_contents(old_content, new_content, single_hunk);
    if single_hunk && patch.len() > 1 {
        log_error(LogError::new(format!(
            "Unexpected number of hunks: {}. Expected 1 hunk.",
            patch.len()
        )));
    }
    get_edits_for_patch(&patch)
}

struct DiffContents {
    old_content: String,
    new_content: String,
}

/// Maps to: CC `showDiffInIDE` (`:216-327`): opens the diff and waits until its
/// tab is saved, closed or rejected. However it ends, or when the turn is
/// aborted first, the tab is closed, once.
async fn show_diff_in_ide(
    file_path: String,
    edits: Vec<FileEdit>,
    ide_client: ConnectedMcpServer,
    tab_name: String,
    abort_controller: Option<AbortController>,
) -> anyhow::Result<DiffContents> {
    let old_file_path =
        crate::utils::path::expand_path(&file_path, None).map_err(anyhow::Error::msg)?;
    let old_content = match crate::utils::file_read::read_file_sync(&old_file_path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let is_cleaned_up = Arc::new(AtomicBool::new(false));
    let cleanup = {
        let (tab_name, ide_client) = (tab_name.clone(), ide_client.clone());
        move || {
            if !is_cleaned_up.swap(true, Ordering::Relaxed) {
                let closed = close_tab_in_ide(tab_name.clone(), ide_client.clone());
                drop(run_to_end(closed));
            }
        }
    };
    let _on_abort = abort_controller.map(|abort_controller| {
        let cleanup = cleanup.clone();
        abort_controller.add_abort_listener(move |_| cleanup())
    });

    let shown = open_diff(&old_file_path, old_content, &edits, &ide_client, &tab_name).await;
    if let Err(error) = &shown {
        log_error(LogError::new(error.to_string()));
    }
    cleanup();
    shown
}

async fn open_diff(
    old_file_path: &std::path::Path,
    old_content: String,
    edits: &[FileEdit],
    ide_client: &ConnectedMcpServer,
    tab_name: &str,
) -> anyhow::Result<DiffContents> {
    let (_, updated_file) = get_patch_for_edits(&old_content, edits).map_err(anyhow::Error::msg)?;

    let mut ide_old_path = old_file_path.display().to_string();
    // "Only convert paths if we're in WSL and IDE is on Windows".
    if crate::utils::platform::get_platform() == crate::utils::platform::Platform::Wsl
        && ide_client.config.ide_running_in_windows == Some(true)
        && let Some(distro) = crate::utils::process_env::var("WSL_DISTRO_NAME").truthy()
    {
        ide_old_path = crate::utils::ide_path_conversion::WindowsToWslConverter::new(Some(distro))
            .to_ide_path(&ide_old_path);
    }

    let arguments = serde_json::json!({
        "old_file_path": ide_old_path,
        "new_file_path": ide_old_path,
        "new_file_contents": updated_file,
        "tab_name": tab_name,
    });
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    let result = call_ide_rpc("openDiff", arguments, ide_client).await?;
    let data = match result {
        Value::Array(data) => data,
        result => vec![result],
    };

    // `isSaveMessage`, `isClosedMessage` and `isRejectedMessage` (`:346-379`).
    let text = |index: usize| data.get(index)?.get("text")?.as_str();
    let is_text = data
        .first()
        .is_some_and(|block| block.get("type").and_then(Value::as_str) == Some("text"));
    let new_content = match (text(0).filter(|_| is_text), text(1)) {
        (Some("FILE_SAVED"), Some(saved)) => saved.to_string(),
        (Some("TAB_CLOSED"), _) => updated_file,
        (Some("DIFF_REJECTED"), _) => old_content.clone(),
        // "Did the user close the IDE?"
        _ => anyhow::bail!("Not accepted"),
    };
    Ok(DiffContents {
        old_content,
        new_content,
    })
}

/// Maps to: CC `closeTabInIDE(tabName, ideClient)` (`:329-344`).
async fn close_tab_in_ide(tab_name: String, ide_client: ConnectedMcpServer) {
    let arguments = serde_json::Map::from_iter([("tab_name".to_string(), Value::String(tab_name))]);
    // "Don't throw - this is a cleanup operation".
    if let Err(error) = call_ide_rpc("close_tab", arguments, &ide_client).await {
        log_error(LogError::new(error.to_string()));
    }
}
