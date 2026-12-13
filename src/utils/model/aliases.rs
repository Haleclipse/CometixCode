//! Model alias tables.
//! Maps to CC `utils/model/aliases.ts`.

/// Maps to: CC `utils/model/aliases.ts:1-9` `MODEL_ALIASES`.
pub const MODEL_ALIASES: &[&str] = &[
    "sonnet",
    "opus",
    "haiku",
    "best",
    "sonnet[1m]",
    "opus[1m]",
    "opusplan",
];

/// Maps to: CC `utils/model/aliases.ts:12-14` `isModelAlias`.
pub fn is_model_alias(model_input: &str) -> bool {
    MODEL_ALIASES.contains(&model_input)
}

/// Maps to: CC `utils/model/aliases.ts:21` `MODEL_FAMILY_ALIASES` — bare family
/// names that act as wildcards in the `availableModels` allowlist.
pub const MODEL_FAMILY_ALIASES: &[&str] = &["sonnet", "opus", "haiku"];

/// Maps to: CC `utils/model/aliases.ts:23-25` `isModelFamilyAlias`.
pub fn is_model_family_alias(model: &str) -> bool {
    MODEL_FAMILY_ALIASES.contains(&model)
}
