//! Query loop transition types.
//! Maps to official `query/transitions.ts`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub reason: String,
    /// Rust actor carrier for a thrown query error (distinct from a yielded API error).
    pub exception: Option<String>,
}

impl Terminal {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            exception: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Continue {
    pub reason: Option<String>,
}

impl Continue {
    pub fn new() -> Self {
        Self { reason: None }
    }

    pub fn with_reason(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
        }
    }

    /// Rust control-flow helper for sites where CC `query.ts` assigns a
    /// `{ type: 'continue' }` transition and immediately advances the query
    /// loop with updated model history.
    pub fn should_continue_query_loop(self) -> bool {
        true
    }
}
