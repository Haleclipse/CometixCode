//! Maps to: CC `components/messages/UserBashOutputMessage.tsx`.

use crate::tools::bash_tool::bash_tool_result_message::{
    BashToolResultContent, BashToolResultMessage,
};
use crate::utils::messages::extract_tag;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserBashOutputMessageProps {
    pub content: String,
    pub verbose: bool,
}

/// Maps to: CC `UserBashOutputMessage.tsx:5-20`.
#[component]
pub fn UserBashOutputMessage(props: &UserBashOutputMessageProps) -> impl Into<AnyElement<'static>> {
    let raw_stdout = extract_tag(&props.content, "bash-stdout").unwrap_or_default();
    // Unwrap <persisted-output> if present — keep the inner content (file path +
    // preview) for the user; the wrapper tag itself is model-facing signaling.
    let stdout = extract_tag(&raw_stdout, "persisted-output").unwrap_or(raw_stdout);
    let stderr = extract_tag(&props.content, "bash-stderr").unwrap_or_default();
    element! {
        BashToolResultMessage(
            content: BashToolResultContent {
                stdout,
                stderr,
                ..BashToolResultContent::default()
            },
            verbose: props.verbose,
        )
    }
}
