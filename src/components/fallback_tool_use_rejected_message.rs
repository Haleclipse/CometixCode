//! Maps to: CC `components/FallbackToolUseRejectedMessage.tsx`.

use crate::components::interrupted_by_user::InterruptedByUser;
use crate::components::message_response::MessageResponse;
use iocraft::prelude::*;

/// Maps to: CC `components/FallbackToolUseRejectedMessage.tsx#FallbackToolUseRejectedMessage`.
#[component]
pub fn FallbackToolUseRejectedMessage() -> impl Into<AnyElement<'static>> {
    element! {
        MessageResponse(height: Some(1)) {
            InterruptedByUser
        }
    }
}
