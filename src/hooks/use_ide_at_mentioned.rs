//! Maps to: CC `hooks/useIdeAtMentioned.ts`.

use crate::hooks::use_ide_selection::CurrentIdeConnection;
use crate::services::mcp::client::McpClient;
use crate::services::mcp::types::McpServerConnection;
use iocraft::prelude::*;

/// CC `IDEAtMentioned`: a file, and lines counted from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct IdeAtMentioned {
    pub file_path: String,
    pub line_start: Option<f64>,
    pub line_end: Option<f64>,
}

const NOTIFICATION_METHOD: &str = "at_mentioned";

/// Maps to: CC `useIdeAtMentioned(mcpClients, onAtMentioned)` (`:33-76`): the
/// connected IDE client gets an `at_mentioned` handler, which delivers while
/// that client is still the current one.
///
/// CC registers again on every render, for the callback of that render. The
/// callback here is a channel, the same one throughout, so once per client is
/// enough.
pub fn use_ide_at_mentioned(
    hooks: &mut Hooks,
    mcp_clients: &[McpServerConnection],
    on_at_mentioned: async_channel::Sender<IdeAtMentioned>,
) {
    let current_ide: CurrentIdeConnection = hooks.use_const(Default::default);
    let ide_client = crate::utils::ide::get_connected_ide_client(mcp_clients)
        .map(|client| client.client.clone());
    let ide_connection = ide_client.as_ref().map(McpClient::connection_id);
    hooks.use_effect(
        move || {
            *current_ide
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = ide_connection;
            let Some(ide_client) = ide_client else {
                return;
            };
            ide_client.set_notification_handler(NOTIFICATION_METHOD, move |params| {
                use futures::FutureExt as _;
                let current = *current_ide
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if current == ide_connection
                    && let Some(at_mentioned) = params.as_ref().and_then(parse_at_mentioned)
                {
                    let _ = on_at_mentioned.try_send(at_mentioned);
                }
                futures::future::ready(()).boxed()
            });
        },
        ide_connection,
    );
}

/// The `params` of CC `AtMentionedSchema` (`:18-27`), "1-based instead of
/// 0-based". `None` where the schema refuses them.
fn parse_at_mentioned(params: &serde_json::Value) -> Option<IdeAtMentioned> {
    let line = |key: &str| match params.get(key) {
        None => Some(None),
        Some(line) => Some(Some(line.as_f64()? + 1.0)),
    };
    Some(IdeAtMentioned {
        file_path: params.get("filePath")?.as_str()?.to_string(),
        line_start: line("lineStart")?,
        line_end: line("lineEnd")?,
    })
}
