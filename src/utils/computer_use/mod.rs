//! Computer Use identifiers.
//!
//! Maps to CC `utils/computerUse/`, which exists under `feature('CHICAGO_MCP')`
//! (on in the 2.1.88 build). Only `common.ts` is ported: the reserved MCP name
//! and the default-disabled built-in read it. The in-process server, executor,
//! lock and cleanup are not.

pub mod common;
