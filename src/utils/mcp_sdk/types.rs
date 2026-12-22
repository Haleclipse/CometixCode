//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/types.js`.
//!
//! rmcp carries the protocol's types; what is here is what the carrier reads
//! that rmcp does not have: the protocol version the OAuth discovery
//! requests carry, the ones a server may answer with, the schemas the SDK
//! `Client` validates an elicitation, its handler's answer and a tool's
//! result against, and the message `McpError` builds.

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

/// Maps to: `CallToolResultSchema` (`:1276-1305`): what a `tools/call` is
/// answered with. A loose object, so the older protocols' `toolResult` stays;
/// a missing `content` is an empty one.
pub(crate) fn call_tool_result_schema() -> &'static Schema {
    static SCHEMA: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::passthrough_object(vec![
            // `RequestMetaSchema` (`:46-55`).
            (
                "_meta",
                zod::passthrough_object(vec![
                    (
                        "progressToken",
                        zod::union(vec![zod::string(), zod::number().int()]).optional(),
                    ),
                    (
                        "io.modelcontextprotocol/related-task",
                        zod::object(vec![("taskId", zod::string())]).optional(),
                    ),
                ])
                .optional(),
            ),
            (
                "content",
                zod::array(content_block_schema()).default(json!([])),
            ),
            ("structuredContent", zod::record(zod::any()).optional()),
            ("isError", zod::boolean().optional()),
        ])
    })
}

/// Maps to: `ContentBlockSchema` (`:1118-1124`) with the schemas it unites
/// (`:1002-1063`, `:1094-1114`).
fn content_block_schema() -> Schema {
    let string = || zod::string().optional();
    let meta = || ("_meta", zod::record(zod::any()).optional());
    // `Base64Schema` (`:743-753`).
    let base64 = || zod::string().refine(is_atob_input, "Invalid Base64 string");
    // `AnnotationsSchema` (`:767-780`). zod reports a bad `lastModified` as an
    // `invalid_format`; here it is a `custom` issue with the same message.
    let annotations = || {
        let role = zod::enumeration(vec!["user", "assistant"]);
        let date = zod::string().refine(
            |value| {
                value
                    .as_str()
                    .is_some_and(zod::regexes::is_datetime_with_offset)
            },
            "Invalid ISO datetime",
        );
        let fields = vec![
            ("audience", zod::array(role).optional()),
            ("priority", zod::number().min(0).max(1).optional()),
            ("lastModified", date.optional()),
        ];
        ("annotations", zod::object(fields).optional())
    };
    let tag = |r#type: &str| ("type", zod::literal(json!(r#type)));
    let media = |r#type: &str| {
        zod::object(vec![
            tag(r#type),
            ("data", base64()),
            ("mimeType", zod::string()),
            annotations(),
            meta(),
        ])
    };
    let resource_contents = |body: ObjectField| {
        zod::object(vec![
            ("uri", zod::string()),
            ("mimeType", string()),
            meta(),
            body,
        ])
    };
    let icon = zod::object(vec![
        ("src", zod::string()),
        ("mimeType", string()),
        ("sizes", zod::array(zod::string()).optional()),
        ("theme", zod::enumeration(vec!["light", "dark"]).optional()),
    ]);
    zod::union(vec![
        zod::object(vec![
            tag("text"),
            ("text", zod::string()),
            annotations(),
            meta(),
        ]),
        media("image"),
        media("audio"),
        // `ResourceLinkSchema`, `ResourceSchema` (`:784-810`) with a type.
        zod::object(vec![
            ("name", zod::string()),
            ("title", string()),
            ("icons", zod::array(icon).optional()),
            ("uri", zod::string()),
            ("description", string()),
            ("mimeType", string()),
            annotations(),
            ("_meta", zod::passthrough_object(vec![]).optional()),
            tag("resource_link"),
        ]),
        zod::object(vec![
            tag("resource"),
            (
                "resource",
                zod::union(vec![
                    resource_contents(("text", zod::string())),
                    resource_contents(("blob", base64())),
                ]),
            ),
            annotations(),
            meta(),
        ]),
    ])
}

/// Whether `atob(value)` does not throw: the "forgiving-base64 decode", which
/// takes white space anywhere and lets the padding out.
fn is_atob_input(value: &serde_json::Value) -> bool {
    let data = value.as_str().unwrap_or_default().bytes();
    let mut data: Vec<u8> = data
        .filter(|byte| !matches!(byte, b'\t' | b'\n' | 0x0c | b'\r' | b' '))
        .collect();
    if data.len() % 4 == 0 {
        for _ in 0..2 {
            data.pop_if(|byte| *byte == b'=');
        }
    }
    data.len() % 4 != 1
        && data
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

/// Maps to: `new McpError(code, message)` (`:2016-2022`): the error's
/// message is `MCP error <code>: <message>`, and that whole string is what
/// `Protocol` sends as the JSON-RPC error's message when a request handler
/// throws it (`shared/protocol.js:390-398`).
pub(crate) fn mcp_error(code: rmcp::model::ErrorCode, message: &str) -> rmcp::ErrorData {
    rmcp::ErrorData::new(code, format!("MCP error {}: {message}", code.0), None)
}
