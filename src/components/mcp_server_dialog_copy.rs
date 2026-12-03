//! Maps to: CC `components/MCPServerDialogCopy.tsx`.

use iocraft::prelude::*;

pub const MCP_SERVER_DOCS_URL: &str = "https://code.claude.com/docs/en/mcp";
pub const MCP_SERVER_DIALOG_COPY: &str = "MCP servers may execute code or access system resources. All tool calls require approval. Learn more in the";

/// Maps to: CC `MCPServerDialogCopy.tsx:5-11`: one `<Text>`, its text and
/// the "MCP documentation" link in one flow.
#[component]
pub fn MCPServerDialogCopy() -> impl Into<AnyElement<'static>> {
    element! {
        Text(
            segments: Some(vec![
                StyledSegment::new(format!("{MCP_SERVER_DIALOG_COPY} ")),
                link_segment(
                    MCP_SERVER_DOCS_URL.to_string(),
                    Some("MCP documentation".to_string()),
                    None,
                    None,
                ),
                StyledSegment::new("."),
            ]),
            wrap: TextWrap::Wrap,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_server_dialog_copy_matches_official_text_and_link() {
        // Wide enough that the sentence, link included, is one line.
        let text = element! { MCPServerDialogCopy() }
            .render(Some(200))
            .to_string();
        assert!(
            text.contains("MCP servers may execute code"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Learn more in the MCP documentation."),
            "canvas=\n{text}"
        );
        assert!(!text.contains("MCP documentation\n."), "canvas=\n{text}");
    }
}
