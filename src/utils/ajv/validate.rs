//! Maps to: what the validate functions npm `ajv` 8.18.0 generates do at run
//! time (`allErrors: true`): the keyword checks of the draft-07 vocabularies,
//! the error objects `errors.ts` `reportError`/`reportExtraError` push, and the
//! `cxt.reset()` truncations of `anyOf`, `oneOf`, `not`, `if` and `contains`;
//! with `runtime/equal` (`fast-deep-equal`) and `runtime/ucs2length`.
//!
//! Data is read as the generated code reads it: a property lookup
//! (`data[prop] !== undefined`) also finds `Object.prototype`'s members, so
//! `required: ["constructor"]` is satisfied by any object and
//! `properties: { constructor: … }` validates the inherited function, which
//! no type accepts.
//!
//! What the generated code throws — V8's `RangeError` when a recursion
//! overflows the stack (here at [`MAX_RECURSION`] nested schemas), the
//! `TypeError`s of an `Object.prototype` format or of `fast-deep-equal`
//! calling an own `valueOf`/`toString` — is the outer `Err`, with V8's
//! message.
//!
//! `not` and the `if` condition run their subschema with `allErrors: false`
//! (an inlined `$ref` inherits that; a called function runs with the
//! instance's `true`). That code nests whatever follows a failed check in its
//! `else`: the groups after a failing one, the keywords after a failing one,
//! the items and properties after a failing one, and `required` and
//! property dependencies report only the first missing property. What is
//! skipped cannot throw.

use super::compile::{
    AdditionalProperties, Compiled, FormatCheck, JsonType, MAX_RECURSION, Node, NodeId, RefTarget,
    Rule, STACK_OVERFLOW, SchemaNode, escape_json_pointer, js_keys, js_number,
};
use crate::utils::bash::shell_quote::is_object_prototype_key;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// One Ajv error object's `instancePath` and `message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub instance_path: String,
    pub message: String,
}

/// What a thrown error says (`error.message`).
type Thrown = String;

/// The value at a data position.
#[derive(Clone, Copy)]
enum Data<'v> {
    Json(&'v Value),
    /// A property name (`propertyNames` validates the keys).
    Key(&'v str),
    /// An `Object.prototype` member a property lookup found on an object
    /// without that own key: a function (`__proto__`, the one object among
    /// them, is never looked up — `allSchemaProperties` drops it).
    Function,
}

/// Runs a compiled schema over `data`: Ajv's `validate(data)` — `Ok(Ok)` for
/// `true`, `Ok(Err)` with `validate.errors` for `false`, `Err` for a throw.
pub(super) fn validate(
    compiled: &Compiled,
    data: &Value,
) -> Result<Result<(), Vec<ValidationError>>, Thrown> {
    if compiled.root_async {
        return Ok(Ok(()));
    }
    let mut run = Run {
        nodes: &compiled.nodes,
        errors: Vec::new(),
        depth: 0,
        all_errors: true,
    };
    run.node(compiled.root, Data::Json(data), "")?;
    Ok(if run.errors.is_empty() {
        Ok(())
    } else {
        Err(run.errors)
    })
}

struct Run<'c> {
    nodes: &'c [Node],
    errors: Vec<ValidationError>,
    depth: usize,
    /// `it.allErrors` of the code running.
    all_errors: bool,
}

impl<'c> Run<'c> {
    /// Whether the code after a check that started at `start` is skipped: it
    /// failed, and `allErrors` is off.
    fn stops(&self, start: usize) -> bool {
        !self.all_errors && self.errors.len() > start
    }

    /// Runs `id` with `allErrors` set to `all_errors`, then restores the
    /// caller's.
    fn node_with(
        &mut self,
        all_errors: bool,
        id: NodeId,
        data: Data<'_>,
        path: &str,
    ) -> Result<(), Thrown> {
        let caller = std::mem::replace(&mut self.all_errors, all_errors);
        let result = self.node(id, data, path);
        self.all_errors = caller;
        result
    }

    /// `core/ref.ts`: an inlined subschema runs in the caller's mode, a
    /// called function in its own (`allErrors: true`).
    fn reference(&mut self, target: RefTarget, data: Data<'_>, path: &str) -> Result<(), Thrown> {
        if target.call {
            self.node_with(true, target.node, data, path)
        } else {
            self.node(target.node, data, path)
        }
    }
    fn error(&mut self, path: &str, message: impl Into<String>) {
        self.errors.push(ValidationError {
            instance_path: path.to_string(),
            message: message.into(),
        });
    }

    /// A subschema's `valid`: `errsCount === errors` after it ran.
    fn valid(&mut self, id: NodeId, data: Data<'_>, path: &str) -> Result<bool, Thrown> {
        let start = self.errors.len();
        self.node(id, data, path)?;
        Ok(self.errors.len() == start)
    }

    fn node(&mut self, id: NodeId, data: Data<'_>, path: &str) -> Result<(), Thrown> {
        if self.depth >= MAX_RECURSION {
            return Err(STACK_OVERFLOW.to_string());
        }
        self.depth += 1;
        let nodes = self.nodes;
        let result = match &nodes[id] {
            Node::Valid | Node::Pending => Ok(()),
            // `boolSchema.ts` `falseSchemaError`.
            Node::False => {
                self.error(path, "boolean schema is false");
                Ok(())
            }
            Node::Schema(schema) => self.schema(schema, data, path),
        };
        self.depth -= 1;
        result
    }

    /// `typeAndKeywords`: the type check before the keywords
    /// (`coerceAndCheckDataType`), then each used group under its type
    /// guard, the type error in a single-type group's `else`; without
    /// `allErrors`, a group runs only while no error came up
    /// (`errors === _errs`).
    fn schema(&mut self, schema: &SchemaNode, data: Data<'_>, path: &str) -> Result<(), Thrown> {
        if let Some(target) = schema.ref_only {
            return self.reference(target, data, path);
        }
        let start = self.errors.len();
        if schema.check_types && !schema.types.iter().any(|ty| is_type(data, *ty)) {
            self.error(path, schema.type_message.clone());
        }
        for group in &schema.groups {
            match group.ty {
                None => self.rules(&group.rules, data, path)?,
                Some(ty) if is_type(data, ty) => self.rules(&group.rules, data, path)?,
                Some(_) if group.type_error_else => {
                    self.error(path, schema.type_message.clone());
                }
                Some(_) => {}
            }
            if self.stops(start) {
                break;
            }
        }
        Ok(())
    }

    fn rules(&mut self, rules: &[Rule], data: Data<'_>, path: &str) -> Result<(), Thrown> {
        let start = self.errors.len();
        for rule in rules {
            self.rule(rule, data, path)?;
            if self.stops(start) {
                break;
            }
        }
        Ok(())
    }

    fn rule(&mut self, rule: &Rule, data: Data<'_>, path: &str) -> Result<(), Thrown> {
        let start = self.errors.len();
        match rule {
            Rule::Ref(target) => self.reference(*target, data, path)?,
            // `validation/const.ts`.
            Rule::Const(value) => {
                if !schema_value_equal(data, value)? {
                    self.error(path, "must be equal to constant");
                }
            }
            // `validation/enum.ts`: `data === v0 || equal(data, v1) || …`.
            Rule::Enum(values) => {
                let mut found = false;
                for value in values {
                    if schema_value_equal(data, value)? {
                        found = true;
                        break;
                    }
                }
                if !found {
                    self.error(path, "must be equal to one of the allowed values");
                }
            }
            // `applicator/not.ts`: the subschema runs without errors of its
            // own (`createErrors: false`, `allErrors: false`), then `reset`.
            Rule::NotAlwaysValid => self.error(path, "must NOT be valid"),
            Rule::Not(target) => {
                self.node_with(false, *target, data, path)?;
                let valid = self.errors.len() == start;
                self.errors.truncate(start);
                if valid {
                    self.error(path, "must NOT be valid");
                }
            }
            // `code.ts` `validateUnion`: branches run until one passes; a
            // pass resets the branches' errors.
            Rule::AnyOf(branches) => {
                for branch in branches {
                    if self.valid(*branch, data, path)? {
                        self.errors.truncate(start);
                        return Ok(());
                    }
                }
                self.error(path, "must match a schema in anyOf");
            }
            // `applicator/oneOf.ts`: a second passing branch stops the run.
            Rule::OneOf(branches) => {
                let mut valid = false;
                for branch in branches {
                    let branch_valid = match branch {
                        Some(branch) => self.valid(*branch, data, path)?,
                        None => true,
                    };
                    if branch_valid && valid {
                        valid = false;
                        break;
                    }
                    if branch_valid {
                        valid = true;
                    }
                }
                if valid {
                    self.errors.truncate(start);
                } else {
                    self.error(path, "must match exactly one schema in oneOf");
                }
            }
            // `applicator/allOf.ts`: `cxt.ok(valid)` after each branch.
            Rule::AllOf(branches) => {
                for branch in branches {
                    self.node(*branch, data, path)?;
                    if self.stops(start) {
                        break;
                    }
                }
            }
            // `applicator/if.ts`: the condition runs with `allErrors: false`
            // and its errors are reset; a failing clause keeps its errors and
            // adds its own.
            Rule::If {
                condition,
                then,
                otherwise,
            } => {
                self.node_with(false, *condition, data, path)?;
                let condition_valid = self.errors.len() == start;
                self.errors.truncate(start);
                let (clause, name) = if condition_valid {
                    (then, "then")
                } else {
                    (otherwise, "else")
                };
                if let Some(clause) = clause
                    && !self.valid(*clause, data, path)?
                {
                    self.error(path, format!("must match \"{name}\" schema"));
                }
            }
            // `validation/limitNumber.ts`.
            Rule::Limit { keyword, limit } => {
                let value = number(data);
                let (fails, ok) = match *keyword {
                    "maximum" => (value > *limit, "<="),
                    "minimum" => (value < *limit, ">="),
                    "exclusiveMaximum" => (value >= *limit, "<"),
                    _ => (value <= *limit, ">"),
                };
                if fails || value.is_nan() {
                    self.error(path, format!("must be {ok} {}", js_number(*limit)));
                }
            }
            // `validation/multipleOf.ts`: `res !== parseInt(res)`, which
            // parses `String(res)`.
            Rule::MultipleOf(divisor) => {
                let res = number(data) / *divisor;
                let parsed = crate::utils::string_utils::js_parse_int(&js_number(res), None);
                if *divisor == 0.0 || res != parsed {
                    self.error(path, format!("must be multiple of {}", js_number(*divisor)));
                }
            }
            // `validation/limitLength.ts` with `ucs2length`: code points.
            Rule::LimitLength { max, limit } => {
                let length = string(data).chars().count() as f64;
                if (*max && length > *limit) || (!*max && length < *limit) {
                    self.error(
                        path,
                        format!(
                            "must NOT have {} than {} characters",
                            if *max { "more" } else { "fewer" },
                            js_number(*limit)
                        ),
                    );
                }
            }
            // `validation/pattern.ts`.
            Rule::Pattern { source, regex } => {
                if regex.find(string(data)).is_none() {
                    self.error(path, format!("must match pattern \"{source}\""));
                }
            }
            // `format/format.ts` `validCondition` for a format
            // `Object.prototype` supplies.
            Rule::Format { name, check } => match check {
                FormatCheck::Fail => self.error(path, format!("must match format \"{name}\"")),
                FormatCheck::Throw(message) => return Err((*message).to_string()),
            },
            // `validation/limitProperties.ts`: `Object.keys(data).length`.
            Rule::LimitProperties { max, limit } => {
                let count = object(data).map_or(0, Map::len) as f64;
                if (*max && count > *limit) || (!*max && count < *limit) {
                    self.error(
                        path,
                        format!(
                            "must NOT have {} than {} properties",
                            if *max { "more" } else { "fewer" },
                            js_number(*limit)
                        ),
                    );
                }
            }
            // `validation/required.ts`: one error per missing property
            // (`allErrorsMode`), or for the first (`exitOnErrorMode`).
            Rule::Required(properties) => {
                for property in properties {
                    if !has_property(data, property) {
                        self.error(path, format!("must have required property '{property}'"));
                        if !self.all_errors {
                            break;
                        }
                    }
                }
            }
            // `validation/limitItems.ts`.
            Rule::LimitItems { max, limit } => {
                let count = array(data).len() as f64;
                if (*max && count > *limit) || (!*max && count < *limit) {
                    self.error(
                        path,
                        format!(
                            "must NOT have {} than {} items",
                            if *max { "more" } else { "fewer" },
                            js_number(*limit)
                        ),
                    );
                }
            }
            // `applicator/additionalItems.ts`.
            Rule::AdditionalItemsFalse { tuple_len } => {
                if array(data).len() > *tuple_len {
                    self.error(path, format!("must NOT have more than {tuple_len} items"));
                }
            }
            // The item loops break at a failing item without `allErrors`.
            Rule::AdditionalItems { tuple_len, node } => {
                let items = array(data);
                for (index, item) in items.iter().enumerate().skip(*tuple_len) {
                    self.node(*node, Data::Json(item), &format!("{path}/{index}"))?;
                    if self.stops(start) {
                        break;
                    }
                }
            }
            // `applicator/items.ts`.
            Rule::ItemsAll(node) => {
                for (index, item) in array(data).iter().enumerate() {
                    self.node(*node, Data::Json(item), &format!("{path}/{index}"))?;
                    if self.stops(start) {
                        break;
                    }
                }
            }
            Rule::ItemsTuple(nodes) => {
                let items = array(data);
                for (index, node) in nodes.iter().enumerate() {
                    if let Some(node) = node
                        && let Some(item) = items.get(index)
                    {
                        self.node(*node, Data::Json(item), &format!("{path}/{index}"))?;
                        if self.stops(start) {
                            break;
                        }
                    }
                }
            }
            // `applicator/contains.ts`: items run until one passes, which
            // resets their errors.
            Rule::ContainsAnyItem => {
                if array(data).is_empty() {
                    self.error(path, "must contain at least 1 valid item(s)");
                }
            }
            Rule::Contains(node) => {
                let mut valid = false;
                for (index, item) in array(data).iter().enumerate() {
                    if self.valid(*node, Data::Json(item), &format!("{path}/{index}"))? {
                        valid = true;
                        break;
                    }
                }
                if valid {
                    self.errors.truncate(start);
                } else {
                    self.error(path, "must contain at least 1 valid item(s)");
                }
            }
            Rule::UniqueItems { item_types } => self.unique_items(array(data), item_types, path)?,
            // `applicator/propertyNames.ts`: each key validated as data at
            // the object's path; an invalid key keeps its errors and adds one.
            Rule::PropertyNames(node) => {
                if let Some(map) = object(data) {
                    for key in js_keys(map) {
                        if !self.valid(*node, Data::Key(key), path)? {
                            self.error(path, "property name must be valid");
                            if !self.all_errors {
                                break;
                            }
                        }
                    }
                }
            }
            // `applicator/additionalProperties.ts`: `for (const key in data)`.
            Rule::AdditionalProperties {
                properties,
                properties_own_proto,
                patterns,
                mode,
            } => {
                let Some(map) = object(data) else {
                    return Ok(());
                };
                for key in js_keys(map) {
                    let defined = properties.iter().any(|property| property == key)
                        || (properties.len() > 8 && *properties_own_proto && key == "__proto__")
                        || patterns.iter().any(|pattern| pattern.find(key).is_some());
                    if defined {
                        continue;
                    }
                    match mode {
                        AdditionalProperties::False => {
                            self.error(path, "must NOT have additional properties");
                        }
                        AdditionalProperties::Schema(node) => {
                            self.node(*node, Data::Json(&map[key]), &child_path(path, key))?;
                        }
                    }
                    if self.stops(start) {
                        break;
                    }
                }
            }
            // `applicator/dependencies.ts`: every property dependency, then
            // every schema dependency. Without `allErrors` the first missing
            // dependency is reported and the rest is skipped.
            Rule::Dependencies {
                properties,
                schemas,
            } => {
                for (property, deps) in properties {
                    if !has_property(data, property) {
                        continue;
                    }
                    for dep in deps {
                        if !has_property(data, dep) {
                            self.error(
                                path,
                                format!(
                                    "must have {} {} when property {property} is present",
                                    if deps.len() == 1 {
                                        "property"
                                    } else {
                                        "properties"
                                    },
                                    deps.join(", ")
                                ),
                            );
                            if !self.all_errors {
                                return Ok(());
                            }
                        }
                    }
                }
                for (property, node) in schemas {
                    if has_property(data, property) {
                        self.node(*node, data, path)?;
                        if self.stops(start) {
                            break;
                        }
                    }
                }
            }
            // `applicator/properties.ts`: `if (data[prop] !== undefined)`.
            Rule::Properties(properties) => {
                let Some(map) = object(data) else {
                    return Ok(());
                };
                for (property, node) in properties {
                    if let Some(value) = property_value(map, property) {
                        self.node(*node, value, &child_path(path, property))?;
                        if self.stops(start) {
                            break;
                        }
                    }
                }
            }
            // `applicator/patternProperties.ts`: pattern by pattern, then key
            // by key; without `allErrors` the key loop breaks at a failing
            // key and the next pattern runs only while all passed.
            Rule::PatternProperties(patterns) => {
                let Some(map) = object(data) else {
                    return Ok(());
                };
                for (pattern, node) in patterns {
                    for key in js_keys(map) {
                        if let Some(node) = node
                            && pattern.find(key).is_some()
                        {
                            self.node(*node, Data::Json(&map[key]), &child_path(path, key))?;
                            if self.stops(start) {
                                break;
                            }
                        }
                    }
                    if self.stops(start) {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Maps to: `validation/uniqueItems.ts`. Item types without `object` or
    /// `array` index items by `String(item)` (strings suffixed `_` when there
    /// are several types), skipping items of other types; otherwise every
    /// pair is compared with `fast-deep-equal`. Both walk from the end.
    fn unique_items(
        &mut self,
        items: &[Value],
        item_types: &[JsonType],
        path: &str,
    ) -> Result<(), Thrown> {
        if items.len() <= 1 {
            return Ok(());
        }
        let duplicate = |earlier: usize, later: usize| {
            format!("must NOT have duplicate items (items ## {earlier} and {later} are identical)")
        };
        let can_optimize = !item_types.is_empty()
            && !item_types
                .iter()
                .any(|ty| matches!(ty, JsonType::Object | JsonType::Array));
        if can_optimize {
            let mut indices: HashMap<String, usize> = HashMap::new();
            for i in (0..items.len()).rev() {
                let item = &items[i];
                if !item_types.iter().any(|ty| is_type(Data::Json(item), *ty)) {
                    continue;
                }
                let mut key = js_property_key(item);
                if item_types.len() > 1 && item.is_string() {
                    key.push('_');
                }
                // `indices["__proto__"] = i` sets the prototype (ignored for
                // a number), so `typeof indices["__proto__"]` stays "object".
                if key == "__proto__" {
                    continue;
                }
                if let Some(&j) = indices.get(&key) {
                    self.error(path, duplicate(j, i));
                    return Ok(());
                }
                indices.insert(key, i);
            }
        } else {
            for i in (0..items.len()).rev() {
                for j in (0..i).rev() {
                    if deep_equal_values(&items[i], &items[j])? {
                        self.error(path, duplicate(j, i));
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

/// Maps to: `compile/validate/dataType.ts` `checkDataType` (`strictNumbers`).
fn is_type(data: Data<'_>, ty: JsonType) -> bool {
    match data {
        Data::Key(_) => ty == JsonType::String,
        Data::Function => false,
        Data::Json(value) => match ty {
            JsonType::String => value.is_string(),
            JsonType::Number => value.is_number(),
            JsonType::Integer => value.as_f64().is_some_and(|number| number.fract() == 0.0),
            JsonType::Boolean => value.is_boolean(),
            JsonType::Null => value.is_null(),
            JsonType::Object => value.is_object(),
            JsonType::Array => value.is_array(),
        },
    }
}

fn number(data: Data<'_>) -> f64 {
    match data {
        Data::Json(value) => value.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn string<'v>(data: Data<'v>) -> &'v str {
    match data {
        Data::Json(Value::String(value)) => value,
        Data::Key(key) => key,
        _ => "",
    }
}

fn array<'v>(data: Data<'v>) -> &'v [Value] {
    match data {
        Data::Json(Value::Array(items)) => items,
        _ => &[],
    }
}

fn object<'v>(data: Data<'v>) -> Option<&'v Map<String, Value>> {
    match data {
        Data::Json(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// `data[prop]` on a JSON object.
fn property_value<'v>(map: &'v Map<String, Value>, property: &str) -> Option<Data<'v>> {
    match map.get(property) {
        Some(value) => Some(Data::Json(value)),
        None if is_object_prototype_key(property) => Some(Data::Function),
        None => None,
    }
}

/// `code.ts` `propertyInData`: `data[prop] !== undefined`.
fn has_property(data: Data<'_>, property: &str) -> bool {
    object(data).is_some_and(|map| property_value(map, property).is_some())
}

fn child_path(path: &str, key: &str) -> String {
    format!("{path}/{}", escape_json_pointer(key))
}

/// `String(item)` as a property key, for a primitive JSON value.
fn js_property_key(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(value) => value.clone(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

/// `const`/`enum`: a schema value that is a non-null object is compared with
/// `fast-deep-equal(data, value)`, any other with `===`.
fn schema_value_equal(data: Data<'_>, value: &Value) -> Result<bool, Thrown> {
    Ok(match data {
        Data::Function => false,
        Data::Key(key) => value.as_str() == Some(key),
        Data::Json(data) => match value {
            Value::Object(_) | Value::Array(_) => deep_equal_values(data, value)?,
            _ => strict_equal(data, value),
        },
    })
}

/// JavaScript `===` between two JSON values from different documents: two
/// objects are never the same reference.
fn strict_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(_), Value::Number(_)) => a.as_f64() == b.as_f64(),
        (Value::String(a), Value::String(b)) => a == b,
        _ => std::ptr::eq(a, b),
    }
}

/// Maps to: npm `fast-deep-equal` 3.1.3 (`runtime/equal`) `equal(a, b)`.
/// An own `constructor` key shadows the inherited one, so `a.constructor !==
/// b.constructor` holds unless both lack it or hold `===` values; an own
/// `valueOf` or `toString` on `a` is not a function, so calling it throws.
/// Arrays and keys are walked from the end, as its loops do.
pub(super) fn deep_equal_values(a: &Value, b: &Value) -> Result<bool, Thrown> {
    if std::ptr::eq(a, b) {
        return Ok(true);
    }
    match (a, b) {
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for i in (0..a.len()).rev() {
                if !deep_equal_values(&a[i], &b[i])? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Object(x), Value::Object(y)) => {
            match (x.get("constructor"), y.get("constructor")) {
                (None, None) => {}
                (Some(p), Some(q)) if strict_equal(p, q) => {}
                _ => return Ok(false),
            }
            if x.contains_key("valueOf") {
                return Err("a.valueOf is not a function".to_string());
            }
            if x.contains_key("toString") {
                return Err("a.toString is not a function".to_string());
            }
            let keys = js_keys(x);
            if keys.len() != y.len() {
                return Ok(false);
            }
            if keys.iter().rev().any(|key| !y.contains_key(*key)) {
                return Ok(false);
            }
            for key in keys.iter().rev() {
                if !deep_equal_values(&x[*key], &y[*key])? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        // Mixed object/array pairs differ by `constructor`.
        _ => Ok(strict_equal(a, b)),
    }
}
