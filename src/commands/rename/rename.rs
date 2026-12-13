//! Maps to: CC `commands/rename/rename.ts:21-82`.
//!
//! Explicit names complete synchronously because Rust's session-storage
//! metadata append boundary is synchronous. Empty args return a typed request
//! for REPL to await `generateSessionName` without blocking the retained frame.
//! Bridge title synchronization is intentionally omitted with the deferred
//! Remote Control/bridge subsystem; local title, agent-name, and AppState
//! updates remain atomic from the command's perspective.

use crate::state::store::AppStore;
use crate::tool::ToolUseContext;
use crate::types::message::Message;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameGenerationRequest {
    pub messages: Vec<Message>,
    pub session_id: String,
    pub full_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameCall {
    Output { text: String, is_error: bool },
    Generate(RenameGenerationRequest),
}

/// Persists both official rename records and updates prompt-bar identity.
pub fn save_session_name(
    session_id: &str,
    new_name: &str,
    full_path: Option<&Path>,
    app_store: &AppStore,
) -> anyhow::Result<()> {
    crate::utils::session_storage::save_custom_title(session_id, new_name, full_path)?;
    crate::utils::session_storage::save_agent_name(session_id, new_name, full_path)?;
    app_store.replace_with(|state| {
        let color = state
            .standalone_agent_context
            .as_ref()
            .and_then(|context| context.color.clone());
        state.standalone_agent_context = Some(
            crate::utils::session_restore::RestoredStandaloneAgentContext {
                name: new_name.to_string(),
                color,
            },
        );
    });
    Ok(())
}

/// Maps to: CC `commands/rename/rename.ts:21-82::call` up to its awaited
/// model-generation branch.
pub fn call(context: &ToolUseContext, args: &str) -> RenameCall {
    if crate::utils::teammate::is_teammate() {
        return RenameCall::Output {
            text: "Cannot rename: This session is a swarm teammate. Teammate names are set by the team leader.".to_string(),
            is_error: false,
        };
    }

    let new_name = args.trim();
    let session_id = crate::bootstrap::state::get_session_id();
    // CC `rename.ts:54` `getTranscriptPath()`: the current session's file.
    let full_path = Some(crate::utils::session_storage::get_transcript_path(None));
    if new_name.is_empty() {
        return RenameCall::Generate(RenameGenerationRequest {
            messages: crate::utils::messages::get_messages_after_compact_boundary(
                &context.messages,
            ),
            session_id,
            full_path,
        });
    }

    // CC `rename.ts:77-83` `context.setAppState` — the command's context is
    // the main thread's.
    match save_session_name(
        &session_id,
        new_name,
        full_path.as_deref(),
        &context.app_store.store_for_set_app_state(),
    ) {
        Ok(()) => RenameCall::Output {
            text: format!("Session renamed to: {new_name}"),
            is_error: false,
        },
        Err(error) => RenameCall::Output {
            text: format!("Failed to rename session: {error}"),
            is_error: true,
        },
    }
}
