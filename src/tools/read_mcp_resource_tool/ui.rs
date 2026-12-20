//! UI-only port of official `tools/ReadMcpResourceTool/UI.tsx`.

use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderTone,
};

use super::{Output, ResourceContent};

/// The Rust stand-in for CC's `outputSchema.safeParse(toolUseResult)`
/// (`UserToolSuccessMessage.tsx:80`): `contents` is required and every
/// element requires `uri` (`ReadMcpResourceTool.ts:30-44`); a malformed
/// element rejects the whole payload, as Zod does.
pub(crate) fn parse_output(value: &serde_json::Value) -> Option<Output> {
    let optional =
        |map: &serde_json::Map<String, serde_json::Value>, key: &str| -> Option<Option<String>> {
            match map.get(key) {
                None => Some(None),
                Some(serde_json::Value::String(value)) => Some(Some(value.clone())),
                Some(_) => None,
            }
        };
    let contents = value
        .as_object()?
        .get("contents")?
        .as_array()?
        .iter()
        .map(|content| {
            let map = content.as_object()?;
            Some(ResourceContent {
                uri: map.get("uri")?.as_str()?.to_string(),
                mime_type: optional(map, "mimeType")?,
                text: optional(map, "text")?,
                blob_saved_to: optional(map, "blobSavedTo")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Output { contents })
}

/// The parsed output the renderer stringifies (`UserToolSuccessMessage.tsx:
/// 80-84` hands it `parsedOutput.data`): Zod builds each parsed object in
/// schema order — `uri`, `mimeType`, `text`, `blobSavedTo`
/// (`ReadMcpResourceTool.ts:32-43`) — not in the order `call()` wrote the
/// result (`super::output_to_value`, `blobSavedTo` before `text`).
pub(crate) fn parsed_output_value(output: &Output) -> serde_json::Value {
    let contents = output
        .contents
        .iter()
        .map(|content| {
            let mut object = serde_json::Map::new();
            object.insert("uri".to_string(), serde_json::json!(&content.uri));
            for (key, value) in [
                ("mimeType", &content.mime_type),
                ("text", &content.text),
                ("blobSavedTo", &content.blob_saved_to),
            ] {
                if let Some(value) = value {
                    object.insert(key.to_string(), serde_json::json!(value));
                }
            }
            serde_json::Value::Object(object)
        })
        .collect::<Vec<_>>();
    serde_json::json!({ "contents": contents })
}

/// Maps to: CC `ReadMcpResourceTool/UI.tsx:24-46` `renderToolResultMessage`
/// — "(No content)" for empty contents, else the pretty-printed JSON body;
/// missing/rejected raw renders nothing (`UserToolSuccessMessage.tsx:72,81`).
pub(crate) fn render_tool_result_message(
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolRenderLine> {
    let Some(output) = raw_output.and_then(parse_output) else {
        return Vec::new();
    };
    // CC `UI.tsx:30-36`: a `<MessageResponse height={1}>` (its one-child
    // `space-between` Box draws nothing).
    if output.contents.is_empty() {
        return vec![ToolRenderLine::new("(No content)", ToolRenderTone::Inactive).with_height(1)];
    }
    let formatted =
        crate::components::messages::user_tool_result_message::utils::pretty_json_for_display(
            &parsed_output_value(&output),
        );
    vec![ToolRenderLine::new(
        formatted.trim(),
        ToolRenderTone::Normal,
    )]
}

pub(crate) fn read_mcp_resource_tool_use_summary(input: &serde_json::Value) -> Option<String> {
    let uri = crate::components::messages::user_tool_result_message::utils::first_string(
        input,
        &["uri"],
    )?;
    let server = crate::components::messages::user_tool_result_message::utils::first_string(
        input,
        &["server"],
    )?;
    Some(format!("Read resource \"{uri}\" from server \"{server}\""))
}
