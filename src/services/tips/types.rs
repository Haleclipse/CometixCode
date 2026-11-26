//! Maps to: CC `services/tips/types.ts` (usage-inferred Tip / TipContext).

/// Maps to: CC `Tip` — spinner tip identity + already-resolved copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tip {
    pub id: String,
    pub content: String,
    pub cooldown_sessions: u64,
}

/// Maps to: CC `TipContext`. CC 2.1.88's `types.ts` is a generated stub, so
/// the shape is the one the REPL passes (`REPL.tsx:2085-2089`) and the
/// registry reads (`tipRegistry.ts:80-91`): `{ theme, readFileState,
/// bashTools }`. `theme` only colors `tip.content({ theme })`, which the
/// port's uncolored tips do not have, so it is not carried.
#[derive(Clone)]
pub struct TipContext {
    pub read_file_state: crate::tool::SharedFileStateCache,
    pub bash_tools: indexmap::IndexSet<String>,
}
