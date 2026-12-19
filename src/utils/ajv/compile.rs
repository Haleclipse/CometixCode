//! Maps to: npm `ajv` 8.18.0 schema compilation (`core.ts` `compile`,
//! `_addSchema`, `compile/index.ts` `compileSchema`/`resolveRef`/
//! `resolveSchema`/`getJsonPointer`, `compile/validate/index.ts`
//! `validateFunctionCode`/`subschemaCode`/`typeAndKeywords`/`schemaKeywords`/
//! `checkStrictTypes`, `compile/validate/dataType.ts`, `compile/resolve.ts`
//! `getSchemaRefs`/`inlineRef`, and the draft-07 vocabularies' `code`
//! functions), for `new Ajv({ allErrors: true })` with no formats added.
//!
//! Ajv generates JavaScript; this port builds a tree of [`Node`]s holding what
//! each generated block decides at compile time, which [`super::validate`]
//! interprets. What throws while Ajv generates code throws here, as an `Err`
//! of the same message: strict mode's unknown keywords and formats, `if`
//! without `then`/`else`, `additionalItems` without tuple `items`,
//! `patternProperties` matching a `properties` name, unresolvable `$ref`s,
//! invalid patterns, malformed URI fragments. What Ajv's default logger
//! (`console`) warns — strict types and tuples, which default to `"log"` — is
//! collected for the caller to print.
//!
//! Ajv's tables (`RULES.keywords`, `RULES.all`, `self.formats`, `this.refs`,
//! `root.refs`) are plain objects, so a lookup by an `Object.prototype` member
//! name (`constructor`, `toString`, …) finds the inherited value: such a
//! schema key is a known keyword with "rules" that no group runs, such a
//! format is defined, such a `$ref` resolves to an always valid function.
//!
//! `getSchemaTypes` pushes `"null"` onto a schema's own `type` array when
//! `nullable` is true; the arrays it would change are recorded
//! ([`Compiler::take_type_mutations`]) for the caller to change after
//! compiling, since the API request carries the same schema object in CC.
//!
//! Deviations: an invalid pattern throws `regress`'s parse error text where
//! Node throws V8's (Bun throws JavaScriptCore's: engine text either way). A
//! reference chain V8 follows until its stack overflows throws V8's
//! `RangeError` message here at a fixed depth ([`MAX_RECURSION`]); a cycle of
//! `$id` aliases, on which Ajv's `resolve` loops forever, resolves nothing. A
//! JSON pointer segment naming a member another prototype adds
//! (`Array.prototype.map`, a function's `prototype`) resolves nothing. A
//! `const`/`enum` value keeps its text from before compiling, where Ajv
//! compares against the live schema object — which differs only when that
//! value is itself compiled as a `nullable` schema through a `$ref`.

use super::uri;
use crate::utils::bash::shell_quote::is_object_prototype_key;
use crate::utils::zod::{js_string, js_to_boolean};
use regress::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub(super) type NodeId = usize;

/// The nesting at which a recursion V8 would carry on until its call stack
/// overflows throws instead: [`STACK_OVERFLOW`], V8's `RangeError` message
/// (JavaScriptCore adds a period). Real schemas and data stay far below it;
/// it bounds the interpreter's recursion, which runs on a stack sized for it
/// (`super::RECURSION_STACK_SIZE`).
pub(super) const MAX_RECURSION: usize = 512;
pub(super) const STACK_OVERFLOW: &str = "Maximum call stack size exceeded";

/// Maps to: `compile/rules.ts` `_jsonTypes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JsonType {
    String,
    Number,
    Integer,
    Boolean,
    Null,
    Object,
    Array,
}

impl JsonType {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "string" => Self::String,
            "number" => Self::Number,
            "integer" => Self::Integer,
            "boolean" => Self::Boolean,
            "null" => Self::Null,
            "object" => Self::Object,
            "array" => Self::Array,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
            Self::Null => "null",
            Self::Object => "object",
            Self::Array => "array",
        }
    }
}

/// `RULES.rules`: the type-independent group, then the `number`, `string`,
/// `array` and `object` groups, each with its keywords in the order the
/// draft-07 vocabularies add them (`vocabularies/draft7.ts`), the applicator's
/// array keywords placed `before: "uniqueItems"`.
const GROUPS: [(Option<JsonType>, &[&str]); 5] = [
    (
        None,
        &[
            "$comment", "id", "$ref", "type", "nullable", "const", "enum", "not", "anyOf", "oneOf",
            "allOf", "if", "then", "else",
        ],
    ),
    (
        Some(JsonType::Number),
        &[
            "maximum",
            "minimum",
            "exclusiveMaximum",
            "exclusiveMinimum",
            "multipleOf",
            "format",
        ],
    ),
    (
        Some(JsonType::String),
        &["maxLength", "minLength", "pattern", "format"],
    ),
    (
        Some(JsonType::Array),
        &[
            "maxItems",
            "minItems",
            "additionalItems",
            "items",
            "contains",
            "uniqueItems",
        ],
    ),
    (
        Some(JsonType::Object),
        &[
            "maxProperties",
            "minProperties",
            "required",
            "propertyNames",
            "additionalProperties",
            "dependencies",
            "properties",
            "patternProperties",
        ],
    ),
];

/// `RULES.all`, in insertion order, with each keyword definition's `type`.
const ALL_RULES: [(&str, &[&str]); 37] = [
    ("$comment", &[]),
    ("id", &[]),
    ("$ref", &[]),
    ("maximum", &["number"]),
    ("minimum", &["number"]),
    ("exclusiveMaximum", &["number"]),
    ("exclusiveMinimum", &["number"]),
    ("multipleOf", &["number"]),
    ("maxLength", &["string"]),
    ("minLength", &["string"]),
    ("pattern", &["string"]),
    ("maxProperties", &["object"]),
    ("minProperties", &["object"]),
    ("required", &["object"]),
    ("maxItems", &["array"]),
    ("minItems", &["array"]),
    ("uniqueItems", &["array"]),
    ("type", &[]),
    ("nullable", &[]),
    ("const", &[]),
    ("enum", &[]),
    ("not", &[]),
    ("anyOf", &[]),
    ("oneOf", &[]),
    ("allOf", &[]),
    ("if", &[]),
    ("then", &[]),
    ("else", &[]),
    ("propertyNames", &["object"]),
    ("additionalProperties", &["object"]),
    ("dependencies", &["object"]),
    ("properties", &["object"]),
    ("patternProperties", &["object"]),
    ("additionalItems", &["array"]),
    ("items", &["array"]),
    ("contains", &["array"]),
    ("format", &["number", "string"]),
];

/// `RULES.keywords` beyond [`ALL_RULES`]: keywords Ajv knows without a rule
/// (`$async`, the core vocabulary's names, the metadata and content
/// vocabularies).
const KNOWN_WITHOUT_RULE: [&str; 16] = [
    "$async",
    "$schema",
    "$id",
    "$defs",
    "$vocabulary",
    "definitions",
    "title",
    "description",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "examples",
    "contentMediaType",
    "contentEncoding",
    "contentSchema",
];

/// The value an `Object.prototype` lookup finds (a function, or
/// `Object.prototype` itself) or a `length`, as a schema: no enumerable key,
/// no `$ref`, so it is always valid, as `true` is.
static OPAQUE: Value = Value::Bool(true);

/// A one-character string a JSON pointer indexes out of a string: as a
/// schema, its key `"0"` is an unknown keyword.
static CHARACTER: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| Value::String("0".to_string()));

/// Each keyword definition's `schemaType`, which `KeywordCxt` checks the
/// keyword's value against (`validSchemaType`; no `$data`).
fn keyword_schema_type(keyword: &str) -> &'static [&'static str] {
    match keyword {
        "$ref" | "pattern" | "format" => &["string"],
        "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum" | "multipleOf"
        | "maxLength" | "minLength" | "maxProperties" | "minProperties" | "maxItems"
        | "minItems" => &["number"],
        "required" | "enum" | "anyOf" | "oneOf" | "allOf" => &["array"],
        "uniqueItems" | "nullable" => &["boolean"],
        "type" => &["string", "array"],
        "not" | "if" | "then" | "else" | "propertyNames" | "contains" => &["object", "boolean"],
        "additionalProperties" | "additionalItems" => &["boolean", "object"],
        "dependencies" | "properties" | "patternProperties" => &["object"],
        "items" => &["object", "array", "boolean"],
        _ => &[],
    }
}

/// Maps to: `compile/validate/keyword.ts` `validSchemaType` (only
/// `additionalProperties` allows `undefined`, and a present key is never
/// that).
fn valid_schema_type(value: &Value, schema_type: &[&str]) -> bool {
    schema_type.is_empty()
        || schema_type.iter().any(|ty| match *ty {
            "array" => value.is_array(),
            "object" => value.is_object(),
            "number" => value.is_number(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            _ => false,
        })
}

/// `normalizeId(id)` on a truthy `$id` or `$ref` value: only a string has
/// `replace`.
fn id_text(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .ok_or_else(|| "id.replace is not a function".to_string())
}

/// `RULES.all[key]`.
fn has_rule(keyword: &str) -> bool {
    ALL_RULES.iter().any(|(rule, _)| *rule == keyword) || is_object_prototype_key(keyword)
}

/// `RULES.keywords[key]`.
fn is_known_keyword(keyword: &str) -> bool {
    has_rule(keyword) || KNOWN_WITHOUT_RULE.contains(&keyword)
}

/// Maps to: `compile/util.ts` `schemaHasRules` over `RULES.all`.
fn schema_has_rules(map: &Map<String, Value>) -> bool {
    map.keys().any(|key| has_rule(key))
}

/// Maps to: `compile/util.ts` `schemaHasRulesButRef`.
fn schema_has_rules_but_ref(map: &Map<String, Value>) -> bool {
    map.keys().any(|key| key != "$ref" && has_rule(key))
}

/// The keys of a JSON object in ECMAScript own-key order (integer indices
/// ascending, then insertion order): JavaScript's `for (key in obj)`.
pub(super) fn js_keys(map: &Map<String, Value>) -> Vec<&str> {
    crate::utils::process_env::ecmascript_object_entries(map.iter())
        .into_iter()
        .map(|(key, _)| key)
        .collect()
}

/// Maps to: `vocabularies/code.ts` `allSchemaProperties`.
fn all_schema_properties(map: Option<&Value>) -> Vec<String> {
    match map {
        Some(Value::Object(map)) => js_keys(map)
            .into_iter()
            .filter(|key| *key != "__proto__")
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Maps to: `compile/util.ts` `escapeJsonPointer`.
pub(super) fn escape_json_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// Maps to: `compile/util.ts` `escapeFragment`.
fn escape_fragment(segment: &str) -> String {
    crate::utils::string_utils::encode_uri_component(&escape_json_pointer(segment))
}

/// A JavaScript array index property name: the canonical decimal form of an
/// integer below 2^32 − 1 (`"01"` and `"+1"` are other property names).
fn js_array_index(key: &str) -> Option<usize> {
    key.parse::<u32>()
        .ok()
        .filter(|index| *index != u32::MAX && index.to_string() == key)
        .map(|index| index as usize)
}

/// Maps to: `compile/util.ts` `unescapeFragment`; `None` where
/// `decodeURIComponent` throws.
fn unescape_fragment(segment: &str) -> Option<String> {
    let decoded = crate::utils::string_utils::decode_uri_component(segment)?;
    Some(decoded.replace("~1", "/").replace("~0", "~"))
}

/// A JavaScript number as `${n}` prints it.
pub(super) fn js_number(value: f64) -> String {
    crate::utils::zod::javascript_number_to_string(value)
}

fn number_value(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

/// `schema.$async`, as `SchemaEnv` reads it.
fn schema_async(schema: &Value) -> bool {
    schema.get("$async").is_some_and(js_to_boolean)
}

/// What a compiled schema position is.
pub(super) enum Node {
    /// `true`, or a schema with no rules (`boolOrEmptySchema`).
    Valid,
    /// `false`: `boolean schema is false`.
    False,
    Schema(SchemaNode),
    /// Reserved while its schema compiles (a recursive `$ref`).
    Pending,
}

/// A schema object with rules (`subSchemaObjCode` / `topSchemaObjCode`).
pub(super) struct SchemaNode {
    /// A `$ref` with no other rule: only the reference applies.
    pub(super) ref_only: Option<RefTarget>,
    /// `getSchemaTypes`: `type`, with `null` for `nullable: true`.
    pub(super) types: Vec<JsonType>,
    /// `must be ${schema.type}`.
    pub(super) type_message: String,
    /// `coerceAndCheckDataType`'s `checkTypes`: the type is checked before
    /// the keywords.
    pub(super) check_types: bool,
    pub(super) groups: Vec<Group>,
}

/// One used `RULES.rules` group.
pub(super) struct Group {
    pub(super) ty: Option<JsonType>,
    pub(super) rules: Vec<Rule>,
    /// `types.length === 1 && types[0] === group.type && typeErrors`: the
    /// type error is the group's `else`.
    pub(super) type_error_else: bool,
}

/// What `additionalProperties` does for an additional key.
pub(super) enum AdditionalProperties {
    False,
    Schema(NodeId),
}

/// What a string-typed `format` named after an `Object.prototype` method
/// does when its function runs with `this` undefined.
pub(super) enum FormatCheck {
    /// `isPrototypeOf` returns false for a primitive.
    Fail,
    /// The others throw a `TypeError` (V8's message).
    Throw(&'static str),
}

/// What a `$ref` runs: a subschema inlined at it (`inlineRefs`), or a call
/// to a compiled validate function (`callRef`), which runs with the
/// instance's own `allErrors` whatever mode the caller is in.
#[derive(Clone, Copy)]
pub(super) struct RefTarget {
    pub(super) node: NodeId,
    pub(super) call: bool,
}

/// The generated code of one keyword.
pub(super) enum Rule {
    Ref(RefTarget),
    Const(Value),
    Enum(Vec<Value>),
    /// `not` over an always valid schema: always fails.
    NotAlwaysValid,
    Not(NodeId),
    AnyOf(Vec<NodeId>),
    /// `None` for an always valid branch.
    OneOf(Vec<Option<NodeId>>),
    AllOf(Vec<NodeId>),
    If {
        condition: NodeId,
        then: Option<NodeId>,
        otherwise: Option<NodeId>,
    },
    /// `maximum`, `minimum`, `exclusiveMaximum`, `exclusiveMinimum`.
    Limit {
        keyword: &'static str,
        limit: f64,
    },
    MultipleOf(f64),
    LimitLength {
        max: bool,
        limit: f64,
    },
    Pattern {
        source: String,
        regex: Regex,
    },
    Format {
        name: String,
        check: FormatCheck,
    },
    LimitProperties {
        max: bool,
        limit: f64,
    },
    Required(Vec<String>),
    LimitItems {
        max: bool,
        limit: f64,
    },
    AdditionalItemsFalse {
        tuple_len: usize,
    },
    AdditionalItems {
        tuple_len: usize,
        node: NodeId,
    },
    ItemsAll(NodeId),
    /// `None` for an always valid position.
    ItemsTuple(Vec<Option<NodeId>>),
    /// `contains` over an always valid schema: at least one item.
    ContainsAnyItem,
    Contains(NodeId),
    UniqueItems {
        item_types: Vec<JsonType>,
    },
    PropertyNames(NodeId),
    AdditionalProperties {
        properties: Vec<String>,
        /// More than 8 properties are looked up with `hasOwnProperty` on the
        /// `properties` object, which finds an own `__proto__` key.
        properties_own_proto: bool,
        patterns: Vec<Regex>,
        mode: AdditionalProperties,
    },
    Dependencies {
        /// `(property, deps)`, `deps` non-empty.
        properties: Vec<(String, Vec<String>)>,
        schemas: Vec<(String, NodeId)>,
    },
    Properties(Vec<(String, NodeId)>),
    /// `(pattern, schema)`; `None` for an always valid schema.
    PatternProperties(Vec<(Regex, Option<NodeId>)>),
}

/// The compiled tree.
pub(super) struct Compiled {
    pub(super) nodes: Vec<Node>,
    pub(super) root: NodeId,
    /// A root `$async`: Ajv's validate function is `async`, so it returns a
    /// Promise, which callers read as valid.
    pub(super) root_async: bool,
}

/// One schema environment registered as a root (`this.schemas`/`this.refs`
/// values): the draft-07 meta-schema, then the compiled schema.
struct Root<'a> {
    schema: &'a Value,
    base_id: String,
    meta: bool,
    node: Option<NodeId>,
}

/// A schema environment a reference resolves to (`SchemaEnv`).
#[derive(Clone)]
struct Resolved<'a> {
    schema: &'a Value,
    base_id: String,
    root: usize,
}

/// A `this.refs` entry: a schema environment's root, or a pointer string.
#[derive(Clone)]
enum GlobalRef {
    Root(usize),
    Path(String),
}

/// A `root.refs` entry: a compiled schema environment (with its schema, for
/// `callRef`'s async check), or a schema inlined at each reference.
#[derive(Clone)]
enum RefEntry<'a> {
    Node(NodeId, &'a Value),
    Inline(Resolved<'a>),
}

/// The compilation context (`SchemaCxt`) of one schema position.
#[derive(Clone)]
struct Cxt<'a> {
    schema: &'a Value,
    err_schema_path: String,
    base_id: String,
    data_types: Vec<JsonType>,
    /// `schemaEnv.root`.
    root: usize,
    /// `schemaEnv.meta`: strict types are not checked.
    env_meta: bool,
    /// `schemaEnv.$async`.
    env_async: bool,
    /// `schemaEnv.baseId`, for strict types messages.
    env_base_id: String,
    /// `opts.validateFormats === false`: the meta-schema compiles with
    /// `_metaOpts`, whose formats are off, and so does every environment its
    /// compilation compiles.
    formats_off: bool,
}

pub(super) const META_SCHEMA_ID: &str = "http://json-schema.org/draft-07/schema";
pub(super) const META_SCHEMA_ALIAS: &str = "http://json-schema.org/schema";

pub(super) struct Compiler<'a> {
    nodes: Vec<Node>,
    roots: Vec<Root<'a>>,
    global_refs: HashMap<String, GlobalRef>,
    /// `root.localRefs`, keyed by the root they belong to.
    local_refs: HashMap<(usize, String), &'a Value>,
    ref_cache: HashMap<(usize, String), RefEntry<'a>>,
    /// `this._compilations`: environments compiling, by `sameSchemaEnv`'s
    /// schema, root and `baseId`.
    compiling: HashMap<(usize, usize, String), NodeId>,
    /// The `type` arrays `getSchemaTypes` pushes `"null"` onto, by address.
    type_mutations: HashSet<usize>,
    schema_depth: usize,
    resolve_depth: usize,
    warnings: Vec<String>,
}

impl<'a> Compiler<'a> {
    /// A compiler with the draft-07 meta-schema registered as the Ajv
    /// constructor registers it (`_addDefaultMetaSchema`: under its id, and
    /// `http://json-schema.org/schema` aliased to that id).
    pub(super) fn new(meta_schema: &'a Value) -> Self {
        let mut global_refs = HashMap::new();
        global_refs.insert(META_SCHEMA_ID.to_string(), GlobalRef::Root(0));
        global_refs.insert(
            META_SCHEMA_ALIAS.to_string(),
            GlobalRef::Path(META_SCHEMA_ID.to_string()),
        );
        Self {
            nodes: Vec::new(),
            roots: vec![Root {
                schema: meta_schema,
                base_id: META_SCHEMA_ID.to_string(),
                meta: true,
                node: None,
            }],
            global_refs,
            local_refs: HashMap::new(),
            ref_cache: HashMap::new(),
            compiling: HashMap::new(),
            type_mutations: HashSet::new(),
            schema_depth: 0,
            resolve_depth: 0,
            warnings: Vec::new(),
        }
    }

    /// Maps to: `_compileMetaSchema`, the compilation `validateSchema`
    /// triggers: the meta-schema under `_metaOpts`.
    pub(super) fn compile_meta(mut self) -> Result<Compiled, String> {
        let root = self.root_node(0)?;
        Ok(Compiled {
            nodes: self.nodes,
            root,
            root_async: false,
        })
    }

    /// Maps to: `resolveSchema`'s `compileSchema.call(this, schOrRef)` of the
    /// meta-schema environment before any `validateSchema` compiled it: the
    /// meta-schema (`meta: true`) under the instance's own options, formats
    /// on — which throws at its first `format`.
    pub(super) fn compile_meta_with_instance_options(mut self) -> Result<(), String> {
        self.compile_root(0, false).map(|_| ())
    }

    /// Maps to: `core.ts` `_addSchema(schema)` up to its `validateSchema`:
    /// `getSchemaRefs`, then the root registered under its id
    /// (`_checkUnique`). The meta-schema compiles first, as the
    /// `validateSchema` CC calls before `compile` compiled it. Returns the
    /// root's index for [`Self::compile_added`].
    pub(super) fn add_schema(&mut self, schema: &'a Value) -> Result<usize, String> {
        self.root_node(0)?;
        // The schema's `$id` is its base.
        let id = match schema.get("$id") {
            Some(Value::String(id)) => id.clone(),
            _ => String::new(),
        };
        let base_id = uri::normalize_id(&id);
        let root_index = self.roots.len();
        self.collect_schema_refs(schema, &base_id, root_index)?;
        if !base_id.starts_with('#') {
            if !base_id.is_empty()
                && (self.global_refs.contains_key(&base_id) || is_object_prototype_key(&base_id))
            {
                return Err(format!(
                    "schema with key or id \"{base_id}\" already exists"
                ));
            }
            self.global_refs
                .insert(base_id.clone(), GlobalRef::Root(root_index));
        }
        self.roots.push(Root {
            schema,
            base_id,
            meta: false,
            node: None,
        });
        Ok(root_index)
    }

    /// Maps to: `_compileSchemaEnv` of the environment [`Self::add_schema`]
    /// registered.
    pub(super) fn compile_added(&mut self, root: usize) -> Result<NodeId, String> {
        self.root_node(root)
    }

    /// What Ajv's logger warned so far, in order.
    pub(super) fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// The addresses of the `type` arrays `getSchemaTypes` pushed `"null"`
    /// onto.
    pub(super) fn take_type_mutations(&mut self) -> HashSet<usize> {
        std::mem::take(&mut self.type_mutations)
    }

    /// The compiled tree of `schema`, whose root node is `root`.
    pub(super) fn into_compiled(self, root: NodeId, schema: &Value) -> Compiled {
        Compiled {
            nodes: self.nodes,
            root,
            root_async: schema_async(schema),
        }
    }

    /// The compiled root of a schema environment, compiled on first use with
    /// its own options.
    fn root_node(&mut self, root: usize) -> Result<NodeId, String> {
        match self.roots[root].node {
            Some(node) => Ok(node),
            None => self.compile_root(root, self.roots[root].meta),
        }
    }

    fn compile_root(&mut self, root: usize, formats_off: bool) -> Result<NodeId, String> {
        let slot = self.reserve();
        self.roots[root].node = Some(slot);
        let env = self.root_env(root);
        let meta = self.roots[root].meta;
        self.compile_env(env, meta, formats_off, slot)?;
        Ok(slot)
    }

    /// Maps to: `compile/index.ts` `compileSchema(sch)`: the environment's
    /// schema compiled as a validate function (`validateFunctionCode`), its
    /// `baseId` falling back to the root's full path (`rootId`).
    fn compile_env(
        &mut self,
        env: Resolved<'a>,
        meta: bool,
        formats_off: bool,
        slot: NodeId,
    ) -> Result<(), String> {
        let root_id = uri::get_full_path(&self.roots[env.root].base_id, true)?;
        let base_id = if env.base_id.is_empty() {
            root_id
        } else {
            env.base_id.clone()
        };
        let cxt = Cxt {
            schema: env.schema,
            err_schema_path: "#".to_string(),
            base_id,
            data_types: Vec::new(),
            root: env.root,
            env_meta: meta,
            env_async: schema_async(env.schema),
            env_base_id: env.base_id,
            formats_off,
        };
        self.schema_code(cxt, true, Some(slot)).map(|_| ())
    }

    fn reserve(&mut self) -> NodeId {
        self.nodes.push(Node::Pending);
        self.nodes.len() - 1
    }

    fn place(&mut self, slot: Option<NodeId>, node: Node) -> NodeId {
        match slot {
            Some(slot) => {
                self.nodes[slot] = node;
                slot
            }
            None => {
                self.nodes.push(node);
                self.nodes.len() - 1
            }
        }
    }

    /// Maps to: `compile/util.ts` `checkStrictMode` with
    /// `strictTypes`/`strictTuples: "log"`: the logger's `warn`.
    fn warn(&mut self, message: String) {
        self.warnings.push(format!("strict mode: {message}"));
    }

    /// Maps to: `compile/util.ts` `checkStrictMode` with `strictSchema: true`:
    /// the thrown message.
    fn strict(message: impl Into<String>) -> String {
        format!("strict mode: {}", message.into())
    }

    /// Maps to: `compile/util.ts` `checkUnknownRules`: `for (const key in
    /// schema)`, which walks a string's or an array's indices too.
    fn check_unknown_rules(schema: &Value) -> Result<(), String> {
        let unknown = |key: &str| Err(Self::strict(format!("unknown keyword: \"{key}\"")));
        match schema {
            Value::Object(map) => {
                for key in js_keys(map) {
                    if !is_known_keyword(key) {
                        return unknown(key);
                    }
                }
                Ok(())
            }
            Value::String(text) if !text.is_empty() => unknown("0"),
            Value::Array(items) if !items.is_empty() => unknown("0"),
            _ => Ok(()),
        }
    }

    /// Maps to: `compile/util.ts` `alwaysValidSchema`: `Object.keys(schema)`
    /// empty is valid, otherwise unknown keys throw (`null` has no keys to
    /// list).
    fn always_valid_schema(schema: &Value) -> Result<bool, String> {
        match schema {
            Value::Bool(value) => Ok(*value),
            Value::Null => Err("Cannot convert undefined or null to object".to_string()),
            Value::Object(map) => {
                if map.is_empty() {
                    return Ok(true);
                }
                Self::check_unknown_rules(schema)?;
                Ok(!schema_has_rules(map))
            }
            _ => {
                Self::check_unknown_rules(schema)?;
                Ok(true)
            }
        }
    }

    /// Maps to: `compile/validate/index.ts` `validateFunctionCode` (`top`,
    /// `topSchemaObjCode`) and `subschemaCode` (`subSchemaObjCode`, with
    /// `updateContext` and `checkAsyncSchema`).
    fn schema_code(
        &mut self,
        cxt: Cxt<'a>,
        top: bool,
        slot: Option<NodeId>,
    ) -> Result<NodeId, String> {
        if self.schema_depth >= MAX_RECURSION {
            return Err(STACK_OVERFLOW.to_string());
        }
        self.schema_depth += 1;
        let result = self.schema_code_inner(cxt, top, slot);
        self.schema_depth -= 1;
        result
    }

    fn schema_code_inner(
        &mut self,
        mut cxt: Cxt<'a>,
        top: bool,
        slot: Option<NodeId>,
    ) -> Result<NodeId, String> {
        if cxt.schema == &Value::Bool(false) {
            return Ok(self.place(slot, Node::False));
        }
        Self::check_unknown_rules(cxt.schema)?;
        // `checkRefsAndKeywords` reads `schema.$ref`.
        if cxt.schema.is_null() {
            return Err("Cannot read properties of null (reading '$ref')".to_string());
        }
        let Value::Object(map) = cxt.schema else {
            return Ok(self.place(slot, Node::Valid));
        };
        if !schema_has_rules(map) {
            return Ok(self.place(slot, Node::Valid));
        }
        let id = match slot {
            Some(slot) => slot,
            None => self.reserve(),
        };
        if !top {
            if let Some(schema_id) = map.get("$id").filter(|id| js_to_boolean(id)) {
                cxt.base_id = uri::resolve_url(&cxt.base_id, id_text(schema_id)?)?;
            }
            if map.get("$async").is_some_and(js_to_boolean) && !cxt.env_async {
                return Err("async schema in sync schema".to_string());
            }
        }
        let node = self.type_and_keywords(&mut cxt, map)?;
        self.nodes[id] = Node::Schema(node);
        Ok(id)
    }

    /// Maps to: `compile/validate/dataType.ts` `getSchemaTypes`, recording
    /// the schema's own `type` array when it pushes `"null"` onto it.
    fn schema_types(&mut self, map: &Map<String, Value>) -> Result<(Vec<JsonType>, bool), String> {
        let (types, pushed_null) = get_schema_types(map)?;
        if pushed_null && let Some(type_array) = map.get("type") {
            self.type_mutations
                .insert(type_array as *const Value as usize);
        }
        Ok((types, pushed_null))
    }

    /// Maps to: `typeAndKeywords` and `schemaKeywords`.
    fn type_and_keywords(
        &mut self,
        cxt: &mut Cxt<'a>,
        map: &'a Map<String, Value>,
    ) -> Result<SchemaNode, String> {
        let (types, pushed_null) = self.schema_types(map)?;
        let check_types =
            !types.is_empty() && !(types.len() == 1 && schema_has_rules_for_type(map, types[0]));
        // `must be ${schema.type}`, read after `getSchemaTypes` changed it.
        let type_message = format!(
            "must be {}{}",
            map.get("type")
                .map(js_string)
                .unwrap_or_else(|| "undefined".to_string()),
            if pushed_null { ",null" } else { "" }
        );
        let mut node = SchemaNode {
            ref_only: None,
            types: types.clone(),
            type_message,
            check_types,
            groups: Vec::new(),
        };

        if map.get("$ref").is_some_and(js_to_boolean) && !schema_has_rules_but_ref(map) {
            if let Some(Rule::Ref(target)) = self.keyword_code(cxt, map, "$ref", None)? {
                node.ref_only = Some(target);
            }
            return Ok(node);
        }

        if !cxt.env_meta {
            self.check_strict_types(cxt, map, &types);
        }

        for (group_type, keywords) in GROUPS {
            if !keywords.iter().any(|keyword| map.contains_key(*keyword)) {
                continue;
            }
            let mut rules = Vec::new();
            for keyword in keywords {
                if map.contains_key(*keyword)
                    && let Some(rule) = self.keyword_code(cxt, map, keyword, group_type)?
                {
                    rules.push(rule);
                }
            }
            node.groups.push(Group {
                ty: group_type,
                rules,
                type_error_else: group_type.is_some()
                    && types.len() == 1
                    && Some(types[0]) == group_type
                    && !check_types,
            });
        }
        Ok(node)
    }

    /// Maps to: `checkStrictTypes` (`strictTypes: "log"`, no
    /// `allowUnionTypes`).
    fn check_strict_types(
        &mut self,
        cxt: &mut Cxt<'a>,
        map: &Map<String, Value>,
        types: &[JsonType],
    ) {
        let path = format!("{}{}", cxt.env_base_id, cxt.err_schema_path);
        let mut messages = Vec::new();
        // `checkContextTypes`.
        if !types.is_empty() {
            if cxt.data_types.is_empty() {
                cxt.data_types = types.to_vec();
            } else {
                for ty in types {
                    if !includes_type(&cxt.data_types, *ty) {
                        messages.push(format!(
                            "type \"{}\" not allowed by context \"{}\"",
                            ty.name(),
                            type_names(&cxt.data_types)
                        ));
                    }
                }
                // `narrowSchemaTypes`.
                let mut narrowed = Vec::new();
                for ty in &cxt.data_types {
                    if includes_type(types, *ty) {
                        narrowed.push(*ty);
                    } else if types.contains(&JsonType::Integer) && *ty == JsonType::Number {
                        narrowed.push(JsonType::Integer);
                    }
                }
                cxt.data_types = narrowed;
            }
        }
        // `checkMultipleTypes`.
        if types.len() > 1 && !(types.len() == 2 && types.contains(&JsonType::Null)) {
            messages.push("use allowUnionTypes to allow union type keyword".to_string());
        }
        // `checkKeywordTypes`.
        for (keyword, keyword_types) in ALL_RULES {
            if keyword_types.is_empty() || !map.contains_key(keyword) {
                continue;
            }
            let applicable = keyword_types.iter().any(|keyword_type| {
                JsonType::parse(keyword_type)
                    .is_some_and(|keyword_type| has_applicable_type(&cxt.data_types, keyword_type))
            });
            if !applicable {
                messages.push(format!(
                    "missing type \"{}\" for keyword \"{keyword}\"",
                    keyword_types.join(",")
                ));
            }
        }
        for message in messages {
            self.warn(format!("{message} at \"{path}\" (strictTypes)"));
        }
    }

    /// `cxt.subschema({ keyword })` or `cxt.subschema({ keyword, schemaProp })`;
    /// `new_data` is a `dataProp`, which resets the data types.
    fn subschema(
        &mut self,
        cxt: &Cxt<'a>,
        keyword: &str,
        prop: Option<&str>,
        schema: &'a Value,
        new_data: bool,
    ) -> Result<NodeId, String> {
        let err_schema_path = match prop {
            Some(prop) => format!(
                "{}/{keyword}/{}",
                cxt.err_schema_path,
                escape_fragment(prop)
            ),
            None => format!("{}/{keyword}", cxt.err_schema_path),
        };
        let sub = Cxt {
            schema,
            err_schema_path,
            data_types: if new_data {
                Vec::new()
            } else {
                cxt.data_types.clone()
            },
            ..cxt.clone()
        };
        self.schema_code(sub, false, None)
    }

    /// Maps to: `vocabularies/code.ts` `usePattern` (`opts.code.regExp`,
    /// `new RegExp`): a pattern `new RegExp` rejects throws its `SyntaxError`.
    fn compile_pattern(pattern: &str, flags: &str) -> Result<Regex, String> {
        Regex::with_flags(pattern, flags)
            .map_err(|error| format!("Invalid regular expression: /{pattern}/{flags}: {error}"))
    }

    /// Maps to: `keywordCode` → each keyword definition's `code`, in the
    /// group of `group` (`ruleType`).
    fn keyword_code(
        &mut self,
        cxt: &Cxt<'a>,
        map: &'a Map<String, Value>,
        keyword: &str,
        group: Option<JsonType>,
    ) -> Result<Option<Rule>, String> {
        let value = &map[keyword];
        // `new KeywordCxt`: the value must be of the keyword's schema type —
        // the meta-schema checks it, except for `nullable` and for schemas a
        // `$ref` reaches outside the checked ones (`default`, `enum`, …).
        let schema_type = keyword_schema_type(keyword);
        if !valid_schema_type(value, schema_type) {
            return Err(format!(
                "{keyword} value must be {}",
                serde_json::to_string(schema_type).unwrap_or_default()
            ));
        }
        Ok(match keyword {
            "$comment" | "type" | "nullable" => None,
            // `core/id.ts`.
            "id" => {
                return Err("NOT SUPPORTED: keyword \"id\", use \"$id\" for schema ID".to_string());
            }
            // `core/ref.ts`.
            "$ref" => Some(Rule::Ref(
                self.ref_code(cxt, value.as_str().unwrap_or_default())?,
            )),
            "const" => Some(Rule::Const(value.clone())),
            "enum" => {
                let values = value.as_array().cloned().unwrap_or_default();
                if values.is_empty() {
                    return Err("enum must have non-empty array".to_string());
                }
                Some(Rule::Enum(values))
            }
            // `applicator/not.ts`.
            "not" => {
                if Self::always_valid_schema(value)? {
                    Some(Rule::NotAlwaysValid)
                } else {
                    Some(Rule::Not(self.subschema(cxt, "not", None, value, false)?))
                }
            }
            // `code.ts` `validateUnion`: an always valid branch (checked in
            // order, stopping there) leaves no code.
            "anyOf" => {
                let branches = value.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut always_valid = false;
                for branch in branches {
                    if Self::always_valid_schema(branch)? {
                        always_valid = true;
                        break;
                    }
                }
                if always_valid {
                    None
                } else {
                    let mut nodes = Vec::new();
                    for (index, branch) in branches.iter().enumerate() {
                        let prop = index.to_string();
                        nodes.push(self.subschema(cxt, "anyOf", Some(&prop), branch, false)?);
                    }
                    Some(Rule::AnyOf(nodes))
                }
            }
            // `applicator/oneOf.ts`.
            "oneOf" => {
                let branches = value.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut nodes = Vec::new();
                for (index, branch) in branches.iter().enumerate() {
                    nodes.push(if Self::always_valid_schema(branch)? {
                        None
                    } else {
                        let prop = index.to_string();
                        Some(self.subschema(cxt, "oneOf", Some(&prop), branch, false)?)
                    });
                }
                Some(Rule::OneOf(nodes))
            }
            // `applicator/allOf.ts`.
            "allOf" => {
                let branches = value.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut nodes = Vec::new();
                for (index, branch) in branches.iter().enumerate() {
                    if Self::always_valid_schema(branch)? {
                        continue;
                    }
                    let prop = index.to_string();
                    nodes.push(self.subschema(cxt, "allOf", Some(&prop), branch, false)?);
                }
                Some(Rule::AllOf(nodes))
            }
            // `applicator/if.ts`.
            "if" => {
                if map.get("then").is_none() && map.get("else").is_none() {
                    return Err(Self::strict(
                        "\"if\" without \"then\" and \"else\" is ignored",
                    ));
                }
                let has_then = match map.get("then") {
                    Some(schema) => !Self::always_valid_schema(schema)?,
                    None => false,
                };
                let has_else = match map.get("else") {
                    Some(schema) => !Self::always_valid_schema(schema)?,
                    None => false,
                };
                if !has_then && !has_else {
                    None
                } else {
                    let condition = self.subschema(cxt, "if", None, value, false)?;
                    let then = if has_then {
                        Some(self.subschema(cxt, "then", None, &map["then"], false)?)
                    } else {
                        None
                    };
                    let otherwise = if has_else {
                        Some(self.subschema(cxt, "else", None, &map["else"], false)?)
                    } else {
                        None
                    };
                    Some(Rule::If {
                        condition,
                        then,
                        otherwise,
                    })
                }
            }
            // `applicator/thenElse.ts`.
            "then" | "else" => {
                if map.get("if").is_none() {
                    return Err(Self::strict(format!(
                        "\"{keyword}\" without \"if\" is ignored"
                    )));
                }
                None
            }
            // `validation/limitNumber.ts`.
            "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum" => Some(Rule::Limit {
                keyword: match keyword {
                    "maximum" => "maximum",
                    "minimum" => "minimum",
                    "exclusiveMaximum" => "exclusiveMaximum",
                    _ => "exclusiveMinimum",
                },
                limit: number_value(value),
            }),
            "multipleOf" => Some(Rule::MultipleOf(number_value(value))),
            // `format/format.ts` `validateFormat`: no format is added, so a
            // name is unknown — strict mode throws — unless `self.formats`
            // inherits it from `Object.prototype`. Such a format has
            // `fmtType` "string": in the string group its function runs on
            // the data with `this` undefined. `_metaOpts` turns formats off.
            "format" => {
                let name = js_string(value);
                if cxt.formats_off {
                    None
                } else if is_object_prototype_key(&name) {
                    if group != Some(JsonType::String) {
                        None
                    } else {
                        match name.as_str() {
                            // `Object(data)`, `"[object Undefined]"`: truthy.
                            "constructor" | "toString" => None,
                            "isPrototypeOf" => Some(Rule::Format {
                                name,
                                check: FormatCheck::Fail,
                            }),
                            "toLocaleString" => Some(Rule::Format {
                                name,
                                check: FormatCheck::Throw(
                                    "Object.prototype.toLocaleString called on null or undefined",
                                ),
                            }),
                            // `Object.prototype` itself: `undefined.test(data)`.
                            "__proto__" => Some(Rule::Format {
                                name,
                                check: FormatCheck::Throw(
                                    "Cannot read properties of undefined (reading 'test')",
                                ),
                            }),
                            _ => Some(Rule::Format {
                                name,
                                check: FormatCheck::Throw(
                                    "Cannot convert undefined or null to object",
                                ),
                            }),
                        }
                    }
                } else {
                    return Err(format!(
                        "unknown format \"{name}\" ignored in schema at path \"{}\"",
                        cxt.err_schema_path
                    ));
                }
            }
            "maxLength" | "minLength" => Some(Rule::LimitLength {
                max: keyword == "maxLength",
                limit: number_value(value),
            }),
            // `validation/pattern.ts`: `unicodeRegExp` adds `u`.
            "pattern" => {
                let source = js_string(value);
                let regex = Self::compile_pattern(&source, "u")?;
                Some(Rule::Pattern { source, regex })
            }
            "maxProperties" | "minProperties" => Some(Rule::LimitProperties {
                max: keyword == "maxProperties",
                limit: number_value(value),
            }),
            // `validation/required.ts`.
            "required" => {
                let required: Vec<String> = value
                    .as_array()
                    .map(|names| names.iter().map(js_string).collect())
                    .unwrap_or_default();
                if required.is_empty() {
                    None
                } else {
                    Some(Rule::Required(required))
                }
            }
            "maxItems" | "minItems" => Some(Rule::LimitItems {
                max: keyword == "maxItems",
                limit: number_value(value),
            }),
            // `applicator/additionalItems.ts`.
            "additionalItems" => match map.get("items") {
                Some(Value::Array(items)) => match value {
                    Value::Bool(false) => Some(Rule::AdditionalItemsFalse {
                        tuple_len: items.len(),
                    }),
                    Value::Object(_) if !Self::always_valid_schema(value)? => {
                        Some(Rule::AdditionalItems {
                            tuple_len: items.len(),
                            node: self.subschema(cxt, "additionalItems", None, value, true)?,
                        })
                    }
                    _ => None,
                },
                _ => {
                    return Err(Self::strict(
                        "\"additionalItems\" is ignored when \"items\" is not an array of schemas",
                    ));
                }
            },
            // `applicator/items.ts`.
            "items" => match value {
                Value::Array(items) => {
                    // `validateTuple`'s `checkStrictTuple` (`strictTuples: "log"`).
                    let len = items.len() as f64;
                    let full_tuple = map.get("minItems").and_then(Value::as_f64) == Some(len)
                        && (map.get("maxItems").and_then(Value::as_f64) == Some(len)
                            || map.get("additionalItems") == Some(&Value::Bool(false)));
                    if !full_tuple {
                        self.warn(format!(
                            "\"items\" is {}-tuple, but minItems or maxItems/additionalItems are not specified or different at path \"{}\"",
                            items.len(),
                            cxt.err_schema_path
                        ));
                    }
                    let mut nodes = Vec::new();
                    for (index, item) in items.iter().enumerate() {
                        nodes.push(if Self::always_valid_schema(item)? {
                            None
                        } else {
                            let prop = index.to_string();
                            Some(self.subschema(cxt, "items", Some(&prop), item, true)?)
                        });
                    }
                    Some(Rule::ItemsTuple(nodes))
                }
                _ => {
                    if Self::always_valid_schema(value)? {
                        None
                    } else {
                        Some(Rule::ItemsAll(
                            self.subschema(cxt, "items", None, value, true)?,
                        ))
                    }
                }
            },
            // `applicator/contains.ts` (no `opts.next`: one valid item).
            "contains" => {
                if Self::always_valid_schema(value)? {
                    Some(Rule::ContainsAnyItem)
                } else {
                    Some(Rule::Contains(
                        self.subschema(cxt, "contains", None, value, true)?,
                    ))
                }
            }
            // `validation/uniqueItems.ts`: the item types are
            // `getSchemaTypes(parentSchema.items)`, which changes `items`
            // the same way.
            "uniqueItems" => {
                if !js_to_boolean(value) {
                    None
                } else {
                    let item_types = match map.get("items") {
                        Some(Value::Object(items)) => self.schema_types(items)?.0,
                        _ => Vec::new(),
                    };
                    Some(Rule::UniqueItems { item_types })
                }
            }
            // `applicator/propertyNames.ts`: the key is new data, typed string.
            "propertyNames" => {
                if Self::always_valid_schema(value)? {
                    None
                } else {
                    let sub = Cxt {
                        schema: value,
                        err_schema_path: format!("{}/propertyNames", cxt.err_schema_path),
                        data_types: vec![JsonType::String],
                        ..cxt.clone()
                    };
                    Some(Rule::PropertyNames(self.schema_code(sub, false, None)?))
                }
            }
            // `applicator/additionalProperties.ts`.
            "additionalProperties" => {
                if Self::always_valid_schema(value)? {
                    None
                } else {
                    let properties = all_schema_properties(map.get("properties"));
                    let mut patterns = Vec::new();
                    for source in all_schema_properties(map.get("patternProperties")) {
                        patterns.push(Self::compile_pattern(&source, "u")?);
                    }
                    let properties_own_proto = properties.len() > 8
                        && map
                            .get("properties")
                            .and_then(Value::as_object)
                            .is_some_and(|properties| properties.contains_key("__proto__"));
                    let mode = match value {
                        Value::Bool(false) => AdditionalProperties::False,
                        _ => AdditionalProperties::Schema(self.subschema(
                            cxt,
                            "additionalProperties",
                            None,
                            value,
                            true,
                        )?),
                    };
                    Some(Rule::AdditionalProperties {
                        properties,
                        properties_own_proto,
                        patterns,
                        mode,
                    })
                }
            }
            // `applicator/dependencies.ts`: `splitDependencies`, then the
            // property dependencies, then the schema dependencies.
            "dependencies" => {
                let mut properties = Vec::new();
                let mut schemas = Vec::new();
                if let Some(dependencies) = value.as_object() {
                    for key in js_keys(dependencies) {
                        if key == "__proto__" {
                            continue;
                        }
                        if let Value::Array(deps) = &dependencies[key]
                            && !deps.is_empty()
                        {
                            properties
                                .push((key.to_string(), deps.iter().map(js_string).collect()));
                        }
                    }
                    for key in js_keys(dependencies) {
                        let schema = &dependencies[key];
                        if key == "__proto__"
                            || schema.is_array()
                            || Self::always_valid_schema(schema)?
                        {
                            continue;
                        }
                        let node = self.subschema(cxt, "dependencies", Some(key), schema, false)?;
                        schemas.push((key.to_string(), node));
                    }
                }
                Some(Rule::Dependencies {
                    properties,
                    schemas,
                })
            }
            // `applicator/properties.ts`.
            "properties" => {
                let mut validated = Vec::new();
                for prop in all_schema_properties(Some(value)) {
                    if !Self::always_valid_schema(&value[&prop])? {
                        validated.push(prop);
                    }
                }
                if validated.is_empty() {
                    None
                } else {
                    let mut nodes = Vec::new();
                    for prop in validated {
                        let node =
                            self.subschema(cxt, "properties", Some(&prop), &value[&prop], true)?;
                        nodes.push((prop, node));
                    }
                    Some(Rule::Properties(nodes))
                }
            }
            // `applicator/patternProperties.ts`.
            "patternProperties" => {
                let patterns = all_schema_properties(Some(value));
                let mut always_valid = HashSet::new();
                for pattern in &patterns {
                    if Self::always_valid_schema(&value[pattern])? {
                        always_valid.insert(pattern.clone());
                    }
                }
                if patterns.is_empty() || always_valid.len() == patterns.len() {
                    None
                } else {
                    let check_properties =
                        map.get("properties").filter(|value| js_to_boolean(value));
                    let mut nodes = Vec::new();
                    for pattern in patterns {
                        // `checkMatchingProperties`: `new RegExp(pat).test(prop)`
                        // for each property, no flags.
                        if let Some(Value::Object(properties)) = check_properties {
                            for prop in js_keys(properties) {
                                if Self::compile_pattern(&pattern, "")?.find(prop).is_some() {
                                    return Err(Self::strict(format!(
                                        "property {prop} matches pattern {pattern} (use allowMatchingProperties)"
                                    )));
                                }
                            }
                        }
                        let regex = Self::compile_pattern(&pattern, "u")?;
                        let node = if always_valid.contains(&pattern) {
                            None
                        } else {
                            Some(self.subschema(
                                cxt,
                                "patternProperties",
                                Some(&pattern),
                                &value[&pattern],
                                true,
                            )?)
                        };
                        nodes.push((regex, node));
                    }
                    Some(Rule::PatternProperties(nodes))
                }
            }
            _ => None,
        })
    }

    /// Maps to: `core/ref.ts` `code` (`callRootRef`, `callValidate`,
    /// `inlineRefs`, `callRef`'s async check) with `compile/index.ts`
    /// `resolveRef` and `inlineOrCompile`.
    fn ref_code(&mut self, cxt: &Cxt<'a>, reference: &str) -> Result<RefTarget, String> {
        let call = |node: NodeId| RefTarget { node, call: true };
        if (reference == "#" || reference == "#/") && cxt.base_id == self.roots[cxt.root].base_id {
            let node = self.root_node(cxt.root)?;
            Self::check_async_ref(cxt, self.roots[cxt.root].schema)?;
            return Ok(call(node));
        }
        let full = uri::resolve_url(&cxt.base_id, reference)?;
        // `root.refs[ref]` inherits `Object.prototype`'s members: an inlined
        // function with no keys.
        if is_object_prototype_key(&full) {
            return Ok(RefTarget {
                node: self.place(None, Node::Valid),
                call: false,
            });
        }
        let entry = match self.ref_cache.get(&(cxt.root, full.clone())).cloned() {
            Some(entry) => entry,
            None => {
                let resolved = match self.resolve(cxt.root, &full)? {
                    Some(resolved) => Some(resolved),
                    None => self
                        .local_refs
                        .get(&(cxt.root, full.clone()))
                        .map(|schema| Resolved {
                            schema,
                            base_id: cxt.base_id.clone(),
                            root: cxt.root,
                        }),
                };
                let Some(resolved) = resolved else {
                    return Err(format!(
                        "can't resolve reference {reference} from id {}",
                        cxt.base_id
                    ));
                };
                let entry = if inline_ref(resolved.schema) {
                    RefEntry::Inline(resolved)
                } else if std::ptr::eq(resolved.schema, self.roots[resolved.root].schema) {
                    // A registered root: its own compilation (`sch.validate`,
                    // or the one in progress).
                    RefEntry::Node(self.root_node(resolved.root)?, resolved.schema)
                } else {
                    let schema = resolved.schema;
                    let key = (
                        schema as *const Value as usize,
                        resolved.root,
                        resolved.base_id.clone(),
                    );
                    let slot = match self.compiling.get(&key) {
                        // `getCompilingSchema`: the same environment, still
                        // compiling.
                        Some(&slot) => slot,
                        None => {
                            let slot = self.reserve();
                            self.compiling.insert(key.clone(), slot);
                            let compiled = self.compile_env(resolved, false, cxt.formats_off, slot);
                            self.compiling.remove(&key);
                            compiled?;
                            slot
                        }
                    };
                    RefEntry::Node(slot, schema)
                };
                self.ref_cache
                    .insert((cxt.root, full.clone()), entry.clone());
                entry
            }
        };
        match entry {
            RefEntry::Node(node, schema) => {
                Self::check_async_ref(cxt, schema)?;
                Ok(call(node))
            }
            RefEntry::Inline(resolved) => {
                // `inlineRefs`: a subschema at the reference, its data types
                // reset, its error schema path the `$ref` itself.
                let sub = Cxt {
                    schema: resolved.schema,
                    err_schema_path: reference.to_string(),
                    data_types: Vec::new(),
                    ..cxt.clone()
                };
                Ok(RefTarget {
                    node: self.schema_code(sub, false, None)?,
                    call: false,
                })
            }
        }
    }

    /// Maps to: `callRef` → `callAsyncRef`: an async schema referenced from a
    /// sync environment throws.
    fn check_async_ref(cxt: &Cxt<'a>, schema: &Value) -> Result<(), String> {
        if schema_async(schema) && !cxt.env_async {
            return Err("async schema referenced by sync schema".to_string());
        }
        Ok(())
    }

    /// Maps to: `compile/index.ts` `resolve`: `this.refs` (following string
    /// aliases), then `resolveSchema`.
    fn resolve(&mut self, root: usize, reference: &str) -> Result<Option<Resolved<'a>>, String> {
        let mut key = reference.to_string();
        let mut seen = HashSet::new();
        while let Some(GlobalRef::Path(path)) = self.global_refs.get(&key).cloned() {
            if !seen.insert(key.clone()) {
                return Ok(None);
            }
            key = path;
        }
        if let Some(GlobalRef::Root(index)) = self.global_refs.get(&key).cloned() {
            return Ok(Some(self.root_env(index)));
        }
        self.resolve_schema(root, &key)
    }

    fn root_env(&self, index: usize) -> Resolved<'a> {
        Resolved {
            schema: self.roots[index].schema,
            base_id: self.roots[index].base_id.clone(),
            root: index,
        }
    }

    /// Maps to: `compile/index.ts` `resolveSchema`, which recurses with
    /// `getJsonPointer` through `$ref`-only schemas.
    fn resolve_schema(
        &mut self,
        root: usize,
        reference: &str,
    ) -> Result<Option<Resolved<'a>>, String> {
        if self.resolve_depth >= MAX_RECURSION {
            return Err(STACK_OVERFLOW.to_string());
        }
        self.resolve_depth += 1;
        let result = self.resolve_schema_inner(root, reference);
        self.resolve_depth -= 1;
        result
    }

    fn resolve_schema_inner(
        &mut self,
        root: usize,
        reference: &str,
    ) -> Result<Option<Resolved<'a>>, String> {
        let (ref_path, fragment) = uri::parse_reference(reference)?;
        let base_id = uri::get_full_path(&self.roots[root].base_id, true)?;
        let root_has_keys = self.roots[root]
            .schema
            .as_object()
            .is_some_and(|map| !map.is_empty());
        if root_has_keys && ref_path == base_id {
            let env = self.root_env(root);
            return self.get_json_pointer(fragment.as_deref(), env);
        }
        let id = uri::normalize_id(&ref_path);
        match self.global_refs.get(&id).cloned() {
            Some(GlobalRef::Path(path)) => {
                let Some(env) = self.resolve_schema(root, &path)? else {
                    return Ok(None);
                };
                if !env.schema.is_object() {
                    return Ok(None);
                }
                self.get_json_pointer(fragment.as_deref(), env)
            }
            Some(GlobalRef::Root(index)) => {
                let env = self.root_env(index);
                if !env.schema.is_object() {
                    return Ok(None);
                }
                if id == uri::normalize_id(reference) {
                    let base_id = match env.schema.get("$id").filter(|id| js_to_boolean(id)) {
                        Some(schema_id) => uri::resolve_url(&base_id, id_text(schema_id)?)?,
                        None => base_id,
                    };
                    return Ok(Some(Resolved {
                        schema: env.schema,
                        base_id,
                        root,
                    }));
                }
                self.get_json_pointer(fragment.as_deref(), env)
            }
            None => Ok(None),
        }
    }

    /// Maps to: `compile/index.ts` `getJsonPointer`. `schema[part]` is a JS
    /// property read: an own key, an array's or a string's canonical index or
    /// `length`, or an inherited `Object.prototype` member (a number's too).
    /// Members other prototypes add (`Array.prototype.map`, a function's
    /// `prototype`, …) resolve nothing here.
    fn get_json_pointer(
        &mut self,
        fragment: Option<&str>,
        env: Resolved<'a>,
    ) -> Result<Option<Resolved<'a>>, String> {
        const PREVENT_SCOPE_CHANGE: [&str; 5] = [
            "properties",
            "patternProperties",
            "enum",
            "dependencies",
            "definitions",
        ];
        let Some(pointer) = fragment.and_then(|fragment| fragment.strip_prefix('/')) else {
            return Ok(None);
        };
        let mut schema = env.schema;
        let mut base_id = env.base_id.clone();
        for part in pointer.split('/') {
            if schema.is_boolean() {
                return Ok(None);
            }
            let key = unescape_fragment(part).ok_or_else(|| "URI malformed".to_string())?;
            let inherited =
                || (key == "length" || is_object_prototype_key(&key)).then_some(&OPAQUE);
            let next = match schema {
                Value::Object(map) => map
                    .get(&key)
                    .or_else(|| is_object_prototype_key(&key).then_some(&OPAQUE)),
                Value::Array(items) => match js_array_index(&key) {
                    Some(index) => items.get(index),
                    None => inherited(),
                },
                Value::String(text) => match js_array_index(&key) {
                    Some(index) => (index < text.encode_utf16().count()).then(|| &*CHARACTER),
                    None => inherited(),
                },
                Value::Number(_) => is_object_prototype_key(&key).then_some(&OPAQUE),
                _ => None,
            };
            let Some(next) = next else {
                return Ok(None);
            };
            schema = next;
            // `typeof schema === "object" && schema[schemaId]`.
            if schema.is_null() {
                return Err("Cannot read properties of null (reading '$id')".to_string());
            }
            if !PREVENT_SCOPE_CHANGE.contains(&part)
                && let Some(schema_id) = schema.get("$id").filter(|id| js_to_boolean(id))
            {
                base_id = uri::resolve_url(&base_id, id_text(schema_id)?)?;
            }
        }
        let mut resolved = None;
        if let Value::Object(map) = schema
            && let Some(reference) = map.get("$ref").filter(|reference| js_to_boolean(reference))
            && !schema_has_rules_but_ref(map)
        {
            let reference = uri::resolve_url(&base_id, id_text(reference)?)?;
            resolved = self.resolve_schema(env.root, &reference)?;
        }
        let resolved = resolved.unwrap_or(Resolved {
            schema,
            base_id,
            root: env.root,
        });
        if std::ptr::eq(resolved.schema, self.roots[resolved.root].schema) {
            return Ok(None);
        }
        Ok(Some(resolved))
    }

    /// Maps to: `compile/resolve.ts` `getSchemaRefs`, walking the schema as
    /// `json-schema-traverse` 1.0.0 does with `allKeys: true`; the local
    /// references belong to the root about to be registered at `root`.
    fn collect_schema_refs(
        &mut self,
        schema: &'a Value,
        base_id: &str,
        root: usize,
    ) -> Result<(), String> {
        if schema.is_boolean() {
            return Ok(());
        }
        let schema_id = uri::normalize_id(match schema.get("$id").filter(|id| js_to_boolean(id)) {
            Some(id) => id_text(id)?,
            None => base_id,
        });
        let path_prefix = uri::get_full_path(&schema_id, false)?;
        let mut walk = RefWalk {
            root,
            root_base: schema_id,
            path_prefix,
            seen: HashSet::new(),
        };
        self.traverse_refs(&mut walk, schema, "", None)
    }

    /// Maps to: `json-schema-traverse` `_traverse` with `getSchemaRefs`'s
    /// callback. The keyword tables are plain objects read with `in`, which
    /// also finds `Object.prototype` names.
    fn traverse_refs(
        &mut self,
        walk: &mut RefWalk,
        schema: &'a Value,
        json_ptr: &str,
        parent_base: Option<&str>,
    ) -> Result<(), String> {
        const KEYWORDS: [&str; 9] = [
            "additionalItems",
            "items",
            "contains",
            "additionalProperties",
            "propertyNames",
            "not",
            "if",
            "then",
            "else",
        ];
        const ARRAY_KEYWORDS: [&str; 4] = ["items", "allOf", "anyOf", "oneOf"];
        const PROPS_KEYWORDS: [&str; 5] = [
            "$defs",
            "definitions",
            "properties",
            "patternProperties",
            "dependencies",
        ];
        const SKIP_KEYWORDS: [&str; 18] = [
            "default",
            "enum",
            "const",
            "required",
            "maximum",
            "minimum",
            "exclusiveMaximum",
            "exclusiveMinimum",
            "multipleOf",
            "maxLength",
            "minLength",
            "pattern",
            "format",
            "maxItems",
            "minItems",
            "uniqueItems",
            "maxProperties",
            "minProperties",
        ];
        let js_in =
            |table: &[&str], key: &str| table.contains(&key) || is_object_prototype_key(key);
        let Value::Object(map) = schema else {
            return Ok(());
        };
        let inner_base = match parent_base {
            // The root: `parentJsonPtr === undefined`.
            None => walk.root_base.clone(),
            Some(parent_base) => {
                let full_path = format!("{}{json_ptr}", walk.path_prefix);
                let mut inner = parent_base.to_string();
                if let Some(Value::String(id)) = map.get("$id") {
                    inner = self.add_schema_ref(walk, schema, id, &inner, &full_path)?;
                }
                for anchor_key in ["$anchor", "$dynamicAnchor"] {
                    if let Some(Value::String(anchor)) = map.get(anchor_key) {
                        if !is_anchor(anchor) {
                            return Err(format!("invalid anchor \"{anchor}\""));
                        }
                        self.add_schema_ref(
                            walk,
                            schema,
                            &format!("#{anchor}"),
                            &inner,
                            &full_path,
                        )?;
                    }
                }
                inner
            }
        };
        for key in js_keys(map) {
            let value = &map[key];
            if let Value::Array(items) = value {
                if js_in(&ARRAY_KEYWORDS, key) {
                    for (index, item) in items.iter().enumerate() {
                        let pointer = format!("{json_ptr}/{key}/{index}");
                        self.traverse_refs(walk, item, &pointer, Some(&inner_base))?;
                    }
                }
            } else if js_in(&PROPS_KEYWORDS, key) {
                if let Value::Object(props) = value {
                    for prop in js_keys(props) {
                        let pointer = format!("{json_ptr}/{key}/{}", escape_json_pointer(prop));
                        self.traverse_refs(walk, &props[prop], &pointer, Some(&inner_base))?;
                    }
                }
            } else if js_in(&KEYWORDS, key) || !js_in(&SKIP_KEYWORDS, key) {
                let pointer = format!("{json_ptr}/{key}");
                self.traverse_refs(walk, value, &pointer, Some(&inner_base))?;
            }
        }
        Ok(())
    }

    /// `getSchemaRefs`'s `addRef`. A key `this.refs` inherits holds a
    /// function (not a string, not an object), which reads as absent;
    /// `__proto__` holds `Object.prototype`, an object without a schema,
    /// which registers nothing.
    fn add_schema_ref(
        &mut self,
        walk: &mut RefWalk,
        schema: &'a Value,
        reference: &str,
        inner_base: &str,
        full_path: &str,
    ) -> Result<String, String> {
        let ambiguous =
            |reference: &str| format!("reference \"{reference}\" resolves to more than one schema");
        let reference = uri::normalize_id(&if inner_base.is_empty() {
            reference.to_string()
        } else {
            // fast-uri's own `resolve`: `ref` is not normalized first.
            uri::resolve(inner_base, reference)?
        });
        if !walk.seen.insert(reference.clone()) {
            return Err(ambiguous(&reference));
        }
        if reference == "__proto__" {
            return Ok(reference);
        }
        let mut existing = self.global_refs.get(&reference).cloned();
        if let Some(GlobalRef::Path(path)) = existing {
            existing = self.global_refs.get(&path).cloned();
        }
        if let Some(GlobalRef::Root(index)) = existing {
            if !super::validate::deep_equal_values(schema, self.roots[index].schema)? {
                return Err(ambiguous(&reference));
            }
        } else if reference != uri::normalize_id(full_path) {
            if reference.starts_with('#') {
                let key = (walk.root, reference.clone());
                if let Some(previous) = self.local_refs.get(&key)
                    && !super::validate::deep_equal_values(schema, previous)?
                {
                    return Err(ambiguous(&reference));
                }
                self.local_refs.insert(key, schema);
            } else {
                self.global_refs
                    .insert(reference.clone(), GlobalRef::Path(full_path.to_string()));
            }
        }
        Ok(reference)
    }
}

/// `getSchemaRefs`'s state across one traversal.
struct RefWalk {
    root: usize,
    root_base: String,
    path_prefix: String,
    /// `schemaRefs`.
    seen: HashSet<String>,
}

/// Maps to: `compile/resolve.ts` `ANCHOR` (`/^[a-z_][-a-z0-9._]*$/i`).
fn is_anchor(anchor: &str) -> bool {
    let mut chars = anchor.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_'))
}

/// Maps to: `compile/resolve.ts` `inlineRef(schema, true)`: a schema with no
/// reference keyword anywhere in it is inlined at each `$ref`.
fn inline_ref(schema: &Value) -> bool {
    const REF_KEYWORDS: [&str; 5] = [
        "$ref",
        "$recursiveRef",
        "$recursiveAnchor",
        "$dynamicRef",
        "$dynamicAnchor",
    ];
    fn has_ref(schema: &Value) -> bool {
        match schema {
            Value::Object(map) => map
                .iter()
                .any(|(key, value)| REF_KEYWORDS.contains(&key.as_str()) || has_ref(value)),
            Value::Array(items) => items.iter().any(has_ref),
            _ => false,
        }
    }
    match schema {
        Value::Bool(_) => true,
        _ => !has_ref(schema),
    }
}

/// Maps to: `compile/validate/dataType.ts` `getSchemaTypes` with
/// `getJSONTypes`; the flag says it pushed `"null"` onto the schema's own
/// `type` array (`getJSONTypes` returns that array itself).
fn get_schema_types(map: &Map<String, Value>) -> Result<(Vec<JsonType>, bool), String> {
    let type_is_array = matches!(map.get("type"), Some(Value::Array(_)));
    let names: Vec<Value> = match map.get("type") {
        Some(Value::Array(names)) => names.clone(),
        Some(value) if js_to_boolean(value) => vec![value.clone()],
        _ => Vec::new(),
    };
    let mut types = Vec::new();
    for name in &names {
        match name.as_str().and_then(JsonType::parse) {
            Some(ty) => types.push(ty),
            None => {
                return Err(format!(
                    "type must be JSONType or JSONType[]: {}",
                    js_string(&Value::Array(names))
                ));
            }
        }
    }
    let nullable = map.get("nullable");
    let mut pushed_null = false;
    if types.contains(&JsonType::Null) {
        if nullable == Some(&Value::Bool(false)) {
            return Err("type: null contradicts nullable: false".to_string());
        }
    } else {
        if types.is_empty() && nullable.is_some() {
            return Err("\"nullable\" cannot be used without \"type\"".to_string());
        }
        if nullable == Some(&Value::Bool(true)) {
            types.push(JsonType::Null);
            pushed_null = type_is_array;
        }
    }
    Ok((types, pushed_null))
}

fn type_names(types: &[JsonType]) -> String {
    types
        .iter()
        .map(|ty| ty.name())
        .collect::<Vec<_>>()
        .join(",")
}

/// Maps to: `compile/validate/applicability.ts` `schemaHasRulesForType`:
/// the type's group has a keyword in the schema (`integer`, `boolean` and
/// `null` have no group).
fn schema_has_rules_for_type(map: &Map<String, Value>, ty: JsonType) -> bool {
    GROUPS.iter().any(|(group_type, keywords)| {
        *group_type == Some(ty) && keywords.iter().any(|keyword| map.contains_key(*keyword))
    })
}

/// Maps to: `compile/validate/index.ts` `includesType`.
fn includes_type(types: &[JsonType], ty: JsonType) -> bool {
    types.contains(&ty) || (ty == JsonType::Integer && types.contains(&JsonType::Number))
}

/// Maps to: `compile/validate/index.ts` `hasApplicableType`.
fn has_applicable_type(schema_types: &[JsonType], keyword_type: JsonType) -> bool {
    schema_types.contains(&keyword_type)
        || (keyword_type == JsonType::Number && schema_types.contains(&JsonType::Integer))
}

#[cfg(test)]
mod phase_rs_a_tests {
    use super::STACK_OVERFLOW;
    use serde_json::{Value, json};

    /// The smallest production stack a caller of the public entry points has
    /// (a std thread's default, tokio's blocking pool); the debug build's
    /// frames are the largest.
    const SMALL_STACK: usize = 2 * 1024 * 1024;

    fn on_small_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(SMALL_STACK)
            .spawn(work)
            .expect("spawn a 2 MiB thread")
            .join()
            .expect("the work finishes without overflowing its stack")
    }

    /// `d0` … `d{n-1}` each an object whose `a` is a `$ref` to the next, and
    /// `d{n}` a string: compiling follows `n` references, one function each.
    fn reference_chain(n: usize) -> Value {
        let mut definitions = serde_json::Map::new();
        for index in 0..n {
            definitions.insert(
                format!("d{index}"),
                json!({
                    "type": "object",
                    "properties": {"a": {"$ref": format!("#/definitions/d{}", index + 1)}},
                }),
            );
        }
        definitions.insert(format!("d{n}"), json!({"type": "string"}));
        json!({"$ref": "#/definitions/d0", "definitions": definitions})
    }

    /// `{"a": … {"a": leaf} …}`, `n` levels deep.
    fn nested_objects(n: usize, leaf: Value) -> Value {
        (0..n).fold(leaf, |value, _| json!({ "a": value }))
    }

    /// Phase validation FP-5d (census §18) and PMR-7: called from a 2 MiB
    /// thread in the debug build, the depth limit, not the caller's stack,
    /// ends a deep chain — compiling runs on a stack of its own
    /// (`super::super::RECURSION_STACK_SIZE`); a 2 MiB caller overflowed
    /// from 48 references before. It pins the compile side only: validating
    /// this data is about as deep as in
    /// `data_128_levels_deep_validates_on_a_2_mib_stack`, which passed on
    /// the caller's stack before. Ajv 8.18.0 in Node 24.12 compiles a
    /// 128-reference chain, passes data 128 levels deep and reports one
    /// `must be object` at `/a`×127 for data a level short. At 255 references
    /// Node still compiles; the port may throw V8's `RangeError` text at its
    /// fixed depth instead (the registered deviation) — either way the thread
    /// comes back.
    #[test]
    fn a_deep_reference_chain_stays_inside_a_2_mib_stack() {
        let (deep, short) = on_small_stack(|| {
            let mut schema = reference_chain(128);
            let validator = crate::utils::ajv::Ajv::new()
                .compile(&mut schema)
                .expect("a 128-reference chain compiles");
            let deep = validator.validate(&nested_objects(128, json!("leaf")));
            let short = validator.validate(&nested_objects(127, json!("leaf")));
            (deep, short)
        });
        assert_eq!(deep, Ok(Ok(())));
        let errors = short.expect("no throw").expect_err("one level short fails");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].instance_path, "/a".repeat(127));
        assert_eq!(errors[0].message, "must be object");

        let outcome = on_small_stack(|| {
            let mut schema = reference_chain(255);
            match crate::utils::ajv::Ajv::new().compile(&mut schema) {
                Ok(validator) => validator
                    .validate(&nested_objects(255, json!("leaf")))
                    .map(|result| result.is_ok()),
                Err(message) => Err(message),
            }
        });
        assert!(
            matches!(&outcome, Ok(true))
                || matches!(&outcome, Err(message) if message == STACK_OVERFLOW),
            "{outcome:?}"
        );
    }

    /// Data 128 levels deep against a schema that refers to itself
    /// (`{"type": "array", "items": {"$ref": "#"}}`), on a 2 MiB thread:
    /// Node 24.12 passes it, and so does the port without running out of
    /// stack.
    #[test]
    fn data_128_levels_deep_validates_on_a_2_mib_stack() {
        let result = on_small_stack(|| {
            let mut schema = json!({"type": "array", "items": {"$ref": "#"}});
            let validator = crate::utils::ajv::Ajv::new()
                .compile(&mut schema)
                .expect("a self-referencing schema compiles");
            let data = (0..128).fold(json!([]), |value, _| json!([value]));
            validator.validate(&data)
        });
        assert_eq!(result, Ok(Ok(())));
    }

    /// PMR-9: validation runs on the recursion stack as well. A phase probe
    /// called the validator directly on a 2 MiB thread in the debug build:
    /// data 128 levels deep passed, 200 levels overflowed and aborted the
    /// process — inside the depth limit. Through `SchemaValidator::validate`
    /// the same 200 levels validate.
    #[test]
    fn data_200_levels_deep_validates_from_a_2_mib_caller() {
        let result = on_small_stack(|| {
            let mut schema = json!({"type": "array", "items": {"$ref": "#"}});
            let validator = crate::utils::ajv::Ajv::new()
                .compile(&mut schema)
                .expect("a self-referencing schema compiles");
            let data = (0..200).fold(json!([]), |value, _| json!([value]));
            validator.validate(&data)
        });
        assert_eq!(result, Ok(Ok(())));
    }

    /// PMR-9: meta-validation (`Ajv::validate_schema`) runs on the recursion
    /// stack too. The same probe meta-validated a schema of 64 nested
    /// `properties` directly on a 2 MiB thread and passed; 128 overflowed
    /// and aborted. Through the public entry the caller's stack is not the
    /// one recursing: it ends valid, or at the depth limit with V8's
    /// `RangeError` text, and the thread comes back.
    #[test]
    fn a_schema_128_properties_deep_meta_validates_from_a_2_mib_caller() {
        let outcome = on_small_stack(|| {
            let schema: Value = (0..128).fold(
                json!({"type": "string"}),
                |inner, _| json!({"properties": {"a": inner}}),
            );
            crate::utils::ajv::Ajv::new().validate_schema(&schema)
        });
        assert!(
            matches!(&outcome, Ok(true))
                || matches!(&outcome, Err(message) if message == STACK_OVERFLOW),
            "{outcome:?}"
        );
    }
}
