//! Maps to: CC `skills/bundled/verifyContent.ts`: the verify bundled skill's
//! content, each .md inlined as a string at build time (Bun's `text` loader,
//! `scripts/build.ts:309-311`); `include_str!` embeds the same bytes, copied
//! unchanged into `verify/` beside this file and kept LF by `.gitattributes`.

/// Maps to: CC `SKILL_MD` (`:6`, `:8`).
pub const SKILL_MD: &str = include_str!("verify/SKILL.md");

/// Maps to: CC `SKILL_FILES` (`:4-5`, `:10-13`), in its key order: the
/// reference files extracted beside the skill on first invocation.
pub const SKILL_FILES: &[(&str, &str)] = &[
    ("examples/cli.md", include_str!("verify/examples/cli.md")),
    (
        "examples/server.md",
        include_str!("verify/examples/server.md"),
    ),
];
