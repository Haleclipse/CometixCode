//! Maps to: npm `ajv` 8.18.0, as CC uses it — one `new Ajv({ allErrors: true
//! })` per `buildSyntheticOutputTool` call
//! (`tools/SyntheticOutputTool/SyntheticOutputTool.ts:127-162`):
//! `validateSchema`, `errorsText`, `compile`, and the compiled function's
//! `errors`.
//!
//! Ajv compiles a schema to generated JavaScript; this port compiles it to a
//! tree the validator interprets ([`compile`], [`validate`]), with the same
//! decisions: the draft-07 keyword order and error messages, every error
//! collected, strict mode's compile-time throws (unknown keywords and
//! formats — no format is added — among them), and its `console.warn`
//! warnings. References resolve through a port of `fast-uri` ([`uri`]). The
//! draft-07 meta-schema is the one Ajv ships
//! (`dist/refs/json-schema-draft-07.json`).
//!
//! A schema whose root `$async` is truthy compiles to an `async` function in
//! Ajv; its Promise is what CC reads as the result, so it always passes (the
//! rejected Promise reaches CC's `unhandledRejection` diagnostics log, which
//! is not ported here).

mod compile;
mod uri;
mod validate;

pub use validate::ValidationError;

use crate::utils::bash::shell_quote::is_object_prototype_key;
use compile::{Compiled, Compiler, META_SCHEMA_ALIAS, META_SCHEMA_ID};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::LazyLock;

#[cfg(test)]
thread_local! {
    /// The strict-mode warnings [`Ajv::compile`] printed on this thread, for
    /// the tests to compare with Ajv's `console.warn`.
    pub(crate) static COMPILE_WARNINGS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The stack compiling and validating recurse on. Their depth is bounded by
/// `compile::MAX_RECURSION` nested nodes, not by the caller's stack: a debug
/// build spends about 52 KB per `$ref` level, and the bound allows about 255
/// levels (≈13 MiB), where a 2 MiB thread — a std thread's default, tokio's
/// blocking pool — overflowed from 48 levels, aborting the process (Node
/// throws a `RangeError` instead). Only the pages used are committed, except
/// under strict overcommit accounting, where the whole size counts.
const RECURSION_STACK_SIZE: usize = 64 * 1024 * 1024;

thread_local! {
    /// Set on the thread [`on_recursion_stack`] runs work on, so a pass that
    /// starts another (compiling validates the schema) stays on it.
    static ON_RECURSION_STACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `work` — a compile or validate pass — on a thread of its own with
/// [`RECURSION_STACK_SIZE`] of stack, in the caller's async context (PORTING
/// A5), whatever stack the caller has. Already on such a thread, or when the
/// thread cannot start, it runs on the current stack.
fn on_recursion_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    if ON_RECURSION_STACK.with(std::cell::Cell::get) {
        return work();
    }
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let mut work = Some(work);
    let output = std::thread::scope(|scope| {
        let work = &mut work;
        std::thread::Builder::new()
            .name("cometix-ajv".to_string())
            .stack_size(RECURSION_STACK_SIZE)
            .spawn_scoped(scope, move || {
                ON_RECURSION_STACK.with(|on| on.set(true));
                let work = work.take().expect("the work runs once");
                async_context.sync_scope(work)
            })
            .inspect_err(|error| {
                crate::utils::debug::log_for_debugging(&format!(
                    "[ajv] could not start a thread with a {RECURSION_STACK_SIZE}-byte stack, running on the caller's: {error}"
                ));
            })
            .ok()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
    });
    match output {
        Some(output) => output,
        None => (work.take().expect("the thread never took the work"))(),
    }
}

/// Ajv's `dist/refs/json-schema-draft-07.json`.
fn meta_schema() -> &'static Value {
    static META_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("json-schema-draft-07.json"))
            .expect("the vendored draft-07 meta-schema is JSON")
    });
    &META_SCHEMA
}

/// The meta-schema's validate function, compiled once with `_metaOpts`.
fn meta_validator() -> &'static Compiled {
    static META_VALIDATOR: LazyLock<Compiled> = LazyLock::new(|| {
        Compiler::new(meta_schema())
            .compile_meta()
            .expect("the draft-07 meta-schema compiles")
    });
    &META_VALIDATOR
}

/// Maps to: an `Ajv` instance (`new Ajv({ allErrors: true })`) and its
/// `errors`.
#[derive(Debug, Default)]
pub struct Ajv {
    errors: Option<Vec<ValidationError>>,
}

/// Maps to: the validate function `ajv.compile` returns.
pub struct SchemaValidator {
    compiled: Compiled,
}

impl SchemaValidator {
    /// `validate(data)`: `Ok(Ok)` when it returns true, `Ok(Err)` with what
    /// `validate.errors` holds when it returns false, `Err` with the message
    /// of what it throws.
    pub fn validate(&self, data: &Value) -> Result<Result<(), Vec<ValidationError>>, String> {
        on_recursion_stack(|| validate::validate(&self.compiled, data))
    }
}

impl Ajv {
    pub fn new() -> Self {
        Self::default()
    }

    /// Maps to: `core.ts` `validateSchema(schema)`: a boolean schema is
    /// valid; otherwise `$schema` — a string, or the draft-07 meta-schema
    /// when absent or empty — names the meta-schema it is validated against.
    /// `Err` is what throws.
    pub fn validate_schema(&mut self, schema: &Value) -> Result<bool, String> {
        let meta = match schema {
            Value::Bool(_) => return Ok(true),
            Value::Null => {
                return Err("Cannot read properties of null (reading '$schema')".to_string());
            }
            _ => match schema.get("$schema") {
                None => META_SCHEMA_ID,
                Some(Value::String(meta)) if meta.is_empty() => META_SCHEMA_ID,
                Some(Value::String(meta)) => meta,
                Some(_) => return Err("$schema must be a string".to_string()),
            },
        };
        Self::get_schema(meta)?;
        self.errors = on_recursion_stack(|| validate::validate(meta_validator(), schema))?.err();
        Ok(self.errors.is_none())
    }

    /// Maps to: `core.ts` `validate($schema, schema)`'s `getSchema`, in an
    /// instance whose only schema is the draft-07 meta-schema. The key
    /// (`normalizeId`) is its id or the `http://json-schema.org/schema`
    /// alias; a key `this.schemas` inherits from `Object.prototype` is a
    /// value without a root, which `compileSchema` reads `root.baseId` of.
    /// Any other reference reaches `resolveSchema`, which compiles the not
    /// yet compiled meta-schema environment with the instance's own options
    /// when the reference's path is one of those two — throwing at its first
    /// `format` — and finds nothing otherwise.
    fn get_schema(meta: &str) -> Result<(), String> {
        let key = uri::normalize_id(meta);
        if key == META_SCHEMA_ID || key == META_SCHEMA_ALIAS {
            return Ok(());
        }
        if is_object_prototype_key(&key) {
            return Err("Cannot read properties of undefined (reading 'baseId')".to_string());
        }
        let (full_path, _) = uri::parse_reference(meta)?;
        let id = uri::normalize_id(&full_path);
        if id == META_SCHEMA_ID || id == META_SCHEMA_ALIAS {
            Compiler::new(meta_schema()).compile_meta_with_instance_options()?;
        }
        Err(format!("no schema with key or ref \"{meta}\""))
    }

    /// Maps to: `core.ts` `errorsText(errors)` with the default separator
    /// (`", "`) and data variable (`"data"`).
    pub fn errors_text(&self) -> String {
        match &self.errors {
            Some(errors) if !errors.is_empty() => errors
                .iter()
                .map(|error| format!("data{} {}", error.instance_path, error.message))
                .collect::<Vec<_>>()
                .join(", "),
            _ => "No errors".to_string(),
        }
    }

    /// Maps to: `core.ts` `compile(schema)` → `_addSchema` (its
    /// `validateSchema(schema, true)` throwing `schema is invalid: …`) →
    /// `_compileSchemaEnv`. The strict-mode warnings print to stderr as the
    /// default logger's `console.warn` does, including those before a throw;
    /// `Err` is what throws. `getSchemaTypes` changes the schema itself: a
    /// `type` array of a `nullable: true` schema it compiles gains `"null"`.
    pub fn compile(&mut self, schema: &mut Value) -> Result<SchemaValidator, String> {
        match schema {
            Value::Null => {
                return Err("Cannot read properties of null (reading '$id')".to_string());
            }
            Value::Number(_) | Value::String(_) => {
                return Err("schema must be object or boolean".to_string());
            }
            _ => {}
        }
        // The warnings print here, on the caller's thread, once the pass on
        // the recursion stack is back.
        let (result, warnings) = on_recursion_stack(|| {
            let (result, warnings, type_mutations) = {
                let mut compiler = Compiler::new(meta_schema());
                let result = self.compile_with(&mut compiler, schema);
                let warnings = compiler.take_warnings();
                let type_mutations = compiler.take_type_mutations();
                (
                    result.map(|root| compiler.into_compiled(root, schema)),
                    warnings,
                    type_mutations,
                )
            };
            if !type_mutations.is_empty() {
                push_null_type(schema, &type_mutations);
            }
            (result, warnings)
        });
        for warning in warnings {
            #[cfg(test)]
            COMPILE_WARNINGS.with(|warnings| warnings.borrow_mut().push(warning.clone()));
            eprintln!("{warning}");
        }
        Ok(SchemaValidator { compiled: result? })
    }

    fn compile_with<'s>(
        &mut self,
        compiler: &mut Compiler<'s>,
        schema: &'s Value,
    ) -> Result<compile::NodeId, String> {
        let root = compiler.add_schema(schema)?;
        if !self.validate_schema(schema)? {
            return Err(format!("schema is invalid: {}", self.errors_text()));
        }
        compiler.compile_added(root)
    }
}

/// `types.push("null")` on each `type` array the compiler recorded, found by
/// the address it had while compiling (nothing moved since).
fn push_null_type(value: &mut Value, targets: &HashSet<usize>) {
    if targets.contains(&(value as *const Value as usize))
        && let Value::Array(items) = value
    {
        items.push(Value::String("null".to_string()));
        return;
    }
    match value {
        Value::Object(map) => {
            for child in map.values_mut() {
                push_null_type(child, targets);
            }
        }
        Value::Array(items) => {
            for child in items {
                push_null_type(child, targets);
            }
        }
        _ => {}
    }
}
