//! The settings JSON Schema handed to the model on failed settings edits.
//!
//! Maps to: CC `utils/settings/schemaOutput.ts` — `toJSONSchema(SettingsSchema(),
//! { unrepresentable: 'any' })` written by `jsonStringify(…, null, 2)`. Computed
//! from the live carrier schema, so the output tracks the same build-time gates
//! (XAA env, USER_TYPE, feature flags) the schema itself froze at first access.

use super::types::settings_schema;
use crate::utils::zod::{ToJsonSchemaParams, Unrepresentable, to_json_schema};

/// Maps to: CC `generateSettingsJSONSchema()` (`schemaOutput.ts:5-8`).
pub fn generate_settings_json_schema() -> String {
    let json_schema = to_json_schema(
        settings_schema(),
        Some(ToJsonSchemaParams {
            unrepresentable: Unrepresentable::Any,
            ..ToJsonSchemaParams::default()
        }),
    );
    crate::utils::slow_operations::json_stringify(&json_schema, 2)
}
