//! Maps to: CC `skills/bundled/claudeApiContent.ts`: the claude-api bundled
//! skill's content. CC's build inlines each .md of `claude-api/` as a string
//! (`scripts/build.ts:309-311`, Bun's `text` loader); `include_str!` embeds
//! the same bytes, copied unchanged into `claude-api/` beside this file and
//! kept LF by `.gitattributes`. CC imports this module lazily
//! (`claudeApi.ts:5-7`, `:190`) so the strings enter memory only when
//! /claude-api runs; here they sit in the binary's read-only data and are
//! never copied until a prompt is built.

/// Maps to: CC `SKILL_MODEL_VARS` (`:31-45`): the values substituted into the
/// .md files' `{{VAR}}` placeholders, written into CC's source rather than
/// read from its model table, so this port's model table is not read either.
pub const SKILL_MODEL_VARS: &[(&str, &str)] = &[
    ("OPUS_ID", "claude-opus-4-6"),
    ("OPUS_NAME", "Claude Opus 4.6"),
    ("SONNET_ID", "claude-sonnet-4-6"),
    ("SONNET_NAME", "Claude Sonnet 4.6"),
    ("HAIKU_ID", "claude-haiku-4-5"),
    ("HAIKU_NAME", "Claude Haiku 4.5"),
    // Previous Sonnet ID — used in "do not append date suffixes" example in SKILL.md.
    ("PREV_SONNET_ID", "claude-sonnet-4-5"),
];

/// Maps to: CC `SKILL_PROMPT` (`:17`, `:47`).
pub const SKILL_PROMPT: &str = include_str!("claude-api/SKILL.md");

/// Maps to: CC `SKILL_FILES` (`:4-29`, `:49-75`), in its insertion order.
pub const SKILL_FILES: &[(&str, &str)] = &[
    (
        "csharp/claude-api.md",
        include_str!("claude-api/csharp/claude-api.md"),
    ),
    (
        "curl/examples.md",
        include_str!("claude-api/curl/examples.md"),
    ),
    (
        "go/claude-api.md",
        include_str!("claude-api/go/claude-api.md"),
    ),
    (
        "java/claude-api.md",
        include_str!("claude-api/java/claude-api.md"),
    ),
    (
        "php/claude-api.md",
        include_str!("claude-api/php/claude-api.md"),
    ),
    (
        "python/agent-sdk/README.md",
        include_str!("claude-api/python/agent-sdk/README.md"),
    ),
    (
        "python/agent-sdk/patterns.md",
        include_str!("claude-api/python/agent-sdk/patterns.md"),
    ),
    (
        "python/claude-api/README.md",
        include_str!("claude-api/python/claude-api/README.md"),
    ),
    (
        "python/claude-api/batches.md",
        include_str!("claude-api/python/claude-api/batches.md"),
    ),
    (
        "python/claude-api/files-api.md",
        include_str!("claude-api/python/claude-api/files-api.md"),
    ),
    (
        "python/claude-api/streaming.md",
        include_str!("claude-api/python/claude-api/streaming.md"),
    ),
    (
        "python/claude-api/tool-use.md",
        include_str!("claude-api/python/claude-api/tool-use.md"),
    ),
    (
        "ruby/claude-api.md",
        include_str!("claude-api/ruby/claude-api.md"),
    ),
    (
        "shared/error-codes.md",
        include_str!("claude-api/shared/error-codes.md"),
    ),
    (
        "shared/live-sources.md",
        include_str!("claude-api/shared/live-sources.md"),
    ),
    (
        "shared/models.md",
        include_str!("claude-api/shared/models.md"),
    ),
    (
        "shared/prompt-caching.md",
        include_str!("claude-api/shared/prompt-caching.md"),
    ),
    (
        "shared/tool-use-concepts.md",
        include_str!("claude-api/shared/tool-use-concepts.md"),
    ),
    (
        "typescript/agent-sdk/README.md",
        include_str!("claude-api/typescript/agent-sdk/README.md"),
    ),
    (
        "typescript/agent-sdk/patterns.md",
        include_str!("claude-api/typescript/agent-sdk/patterns.md"),
    ),
    (
        "typescript/claude-api/README.md",
        include_str!("claude-api/typescript/claude-api/README.md"),
    ),
    (
        "typescript/claude-api/batches.md",
        include_str!("claude-api/typescript/claude-api/batches.md"),
    ),
    (
        "typescript/claude-api/files-api.md",
        include_str!("claude-api/typescript/claude-api/files-api.md"),
    ),
    (
        "typescript/claude-api/streaming.md",
        include_str!("claude-api/typescript/claude-api/streaming.md"),
    ),
    (
        "typescript/claude-api/tool-use.md",
        include_str!("claude-api/typescript/claude-api/tool-use.md"),
    ),
];
