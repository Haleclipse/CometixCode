//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/types.js`.
//!
//! rmcp carries the protocol's types; what is here is what the carrier reads
//! that rmcp does not have: the protocol version the OAuth discovery
//! requests carry, the ones a server may answer with, the schemas the SDK
//! `Client` validates an elicitation and its handler's answer against, and
//! the message `McpError` builds.

use crate::utils::zod::{self, ObjectField, Schema};
use serde_json::json;

/// Maps to: `:2` `LATEST_PROTOCOL_VERSION`, the `MCP-Protocol-Version` OAuth
/// discovery requests carry.
pub(crate) const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Maps to: `:4` `SUPPORTED_PROTOCOL_VERSIONS`: the versions a server may
/// answer `initialize` with.
pub(crate) const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = [
    LATEST_PROTOCOL_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

/// Maps to: `PrimitiveSchemaDefinitionSchema` (`:1714`) with the schemas it
/// unites (`:1605-1710`): what a form's field may be. A field comes out with
/// the keys of the first of them it fits.
fn primitive_schema_definition_schema() -> Schema {
    let string = || zod::string().optional();
    let number = || zod::number().optional();
    let strings = || zod::array(zod::string());
    let field = |r#type: Schema, rest: Vec<ObjectField>| {
        let mut fields = vec![
            ("type", r#type),
            ("title", string()),
            ("description", string()),
        ];
        fields.extend(rest);
        zod::object(fields)
    };
    let titled_options = || {
        zod::array(zod::object(vec![
            ("const", zod::string()),
            ("title", zod::string()),
        ]))
    };
    let single_select = |options: Vec<ObjectField>| {
        let mut rest = options;
        rest.push(("default", string()));
        field(zod::literal(json!("string")), rest)
    };
    let multi_select = |items: Vec<ObjectField>| {
        field(
            zod::literal(json!("array")),
            vec![
                ("minItems", number()),
                ("maxItems", number()),
                ("items", zod::object(items)),
                ("default", strings().optional()),
            ],
        )
    };
    zod::union(vec![
        // `EnumSchemaSchema` (`:1710`).
        zod::union(vec![
            single_select(vec![
                ("enum", strings()),
                ("enumNames", strings().optional()),
            ]),
            zod::union(vec![
                single_select(vec![("enum", strings())]),
                single_select(vec![("oneOf", titled_options())]),
            ]),
            zod::union(vec![
                multi_select(vec![
                    ("type", zod::literal(json!("string"))),
                    ("enum", strings()),
                ]),
                multi_select(vec![("anyOf", titled_options())]),
            ]),
        ]),
        field(
            zod::literal(json!("boolean")),
            vec![("default", zod::boolean().optional())],
        ),
        field(
            zod::literal(json!("string")),
            vec![
                ("minLength", number()),
                ("maxLength", number()),
                (
                    "format",
                    zod::enumeration(vec!["email", "uri", "date", "date-time"]).optional(),
                ),
                ("default", string()),
            ],
        ),
        field(
            zod::enumeration(vec!["number", "integer"]),
            vec![
                ("minimum", number()),
                ("maximum", number()),
                ("default", number()),
            ],
        ),
    ])
}

/// Maps to: `ElicitRequestSchema` (`:1770-1773`) over
/// `ElicitRequestParamsSchema` (`:1718-1764`). `_meta` is left out: rmcp has
/// taken it off the params by the time they are here.
pub(crate) fn elicit_request_schema() -> &'static Schema {
    static SCHEMA: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let params = |rest: Vec<ObjectField>| {
            // `TaskAugmentedRequestParamsSchema` (`:68-78`).
            let mut fields = vec![(
                "task",
                zod::object(vec![("ttl", zod::number().optional())]).optional(),
            )];
            fields.extend(rest);
            zod::object(fields)
        };
        zod::object(vec![
            ("method", zod::literal(json!("elicitation/create"))),
            (
                "params",
                zod::union(vec![
                    params(vec![
                        ("mode", zod::literal(json!("form")).optional()),
                        ("message", zod::string()),
                        (
                            "requestedSchema",
                            zod::object(vec![
                                ("type", zod::literal(json!("object"))),
                                (
                                    "properties",
                                    zod::record(primitive_schema_definition_schema()),
                                ),
                                ("required", zod::array(zod::string()).optional()),
                            ]),
                        ),
                    ]),
                    params(vec![
                        ("mode", zod::literal(json!("url"))),
                        ("message", zod::string()),
                        ("elicitationId", zod::string()),
                        ("url", zod::string().url()),
                    ]),
                ]),
            ),
        ])
    })
}

/// Maps to: `ElicitResultSchema` (`:1797-1812`), `ResultSchema.extend(…)`:
/// an action, and a content whose values are strings, numbers, booleans or
/// arrays of strings; a `null` content is taken as none. `ResultSchema` is a
/// loose object with an optional `_meta` (`:101-107`); the `_meta` field is
/// left out, as a handler's `ElicitationResult` never carries one.
pub(crate) fn elicit_result_schema() -> &'static Schema {
    static SCHEMA: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::passthrough_object(vec![
            (
                "action",
                zod::enumeration(vec!["accept", "decline", "cancel"]),
            ),
            (
                "content",
                zod::preprocess(
                    |value| (!value.is_null()).then(|| value.clone()),
                    zod::record(zod::union(vec![
                        zod::string(),
                        zod::number(),
                        zod::boolean(),
                        zod::array(zod::string()),
                    ]))
                    .optional(),
                ),
            ),
        ])
    })
}

/// Maps to: `new McpError(code, message)` (`:2016-2022`): the error's
/// message is `MCP error <code>: <message>`, and that whole string is what
/// `Protocol` sends as the JSON-RPC error's message when a request handler
/// throws it (`shared/protocol.js:390-398`).
pub(crate) fn mcp_error(code: rmcp::model::ErrorCode, message: &str) -> rmcp::ErrorData {
    rmcp::ErrorData::new(code, format!("MCP error {}: {message}", code.0), None)
}
