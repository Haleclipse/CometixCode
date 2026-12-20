//! Computer Use identifiers.
//!
//! Maps to CC `utils/computerUse/`, which exists under `feature('CHICAGO_MCP')`
//! (on in the 2.1.88 build). Ported: `common.ts` (the reserved MCP name and the
//! default-disabled built-in read it) and `toolRendering.tsx`. The in-process
//! server, executor, lock and cleanup are not.

pub mod common;
pub mod tool_rendering;
