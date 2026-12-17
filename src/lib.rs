#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
//! # llmserde-jsonschema
//!
//! Standalone JSON Schema generation helpers for LLM structured outputs.
//!
//! This crate provides a thin ergonomic layer over [`schemars`] for generating
//! JSON Schemas from Rust types. It is intentionally minimal: no provider
//! adapters, no transport types, no sanitizer internals.
//!
//! ## Quick start
//!
//! ```rust
//! use llmserde_jsonschema::json_schema_for;
//! use schemars::JsonSchema;
//!
//! #[derive(JsonSchema)]
//! struct Sentiment {
//!     label: String,
//!     confidence: f64,
//! }
//!
//! // Generate a raw JSON Schema value
//! let schema = json_schema_for::<Sentiment>();
//! assert!(schema.is_object());
//! ```
//!
//! For provider-facing structured output, prefer
//! `llmserde_providers::schema::structured_output_for` together with
//! `llmserde_providers::types::{ResponseFormat, JsonSchemaSpec}`.
//! This crate does not define provider response-format wrappers.

pub use schemars::JsonSchema;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};

/// Generate a JSON Schema for `T` as a [`serde_json::Value`].
#[must_use]
pub fn json_schema_for<T: schemars::JsonSchema>() -> serde_json::Value {
    let schema = schemars::schema_for!(T);
    match serde_json::to_value(schema) {
        Ok(value) => value,
        Err(_) => serde_json::Value::Null,
    }
}

/// Approximate a JSON Schema for constrained-output providers.
///
/// This transforms a general JSON Schema into a provider-oriented subset used by
/// providers such as OpenAI Structured Outputs:
///
/// - every object schema gets `additionalProperties: false`
/// - every property key is listed in `required`
/// - root-local `$defs`/`definitions` references are inlined when acyclic
/// - `oneOf` becomes `anyOf` (exclusive alternatives become inclusive)
/// - unsupported composition and metadata keywords are removed
///
/// This is neither equivalence-preserving nor a schema validator: requiring
/// properties strengthens constraints, while pruning composition weakens them.
/// Provider support is not established by successful normalization. Conflicting
/// reference siblings are refused instead of overwritten; general constraint
/// intersection is not implemented.
///
/// The normalizer intentionally works on generic [`serde_json::Value`] schemas
/// so it can be used for schemars output as well as graph-authored schemas.
/// Post-hoc validation should still use the original authored schema; this API
/// is for provider-facing constrained decoding.
pub fn normalize_for_constrained_output(schema: Value) -> Result<Value, NormalizeError> {
    normalize_for_constrained_output_with(schema, NormalizeBudget::default())
}

/// Normalize with an explicit expansion budget.
///
/// See [`normalize_for_constrained_output`]. Inlining duplicates referenced
/// subtrees, so the budget bounds what an adversarial or merely deep schema can
/// cost.
pub fn normalize_for_constrained_output_with(
    schema: Value,
    budget: NormalizeBudget,
) -> Result<Value, NormalizeError> {
    let structural_nodes = match measure_structure(&schema, budget, 0) {
        Ok(nodes) => nodes,
        Err(error) => {
            drop_iteratively(schema);
            return Err(error);
        }
    };
    let definitions = collect_root_definitions(&schema);
    let mut normalizer = ConstrainedOutputNormalizer {
        definitions,
        budget,
        nodes: 0,
        structural_nodes,
    };
    let mut normalized = schema;
    normalizer.normalize_value(&mut normalized, &mut Vec::new(), 0)?;
    check_structure(&normalized, budget)?;
    Ok(normalized)
}

// Inspect caller-constructed Values before recursive cloning or traversal.
fn check_structure(schema: &Value, budget: NormalizeBudget) -> Result<(), NormalizeError> {
    measure_structure(schema, budget, 0).map(|_| ())
}

fn measure_structure(
    schema: &Value,
    budget: NormalizeBudget,
    depth: usize,
) -> Result<usize, NormalizeError> {
    let mut pending = vec![(schema, depth)];
    let mut nodes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > budget.max_depth {
            return Err(NormalizeError::BudgetExceeded {
                kind: "depth",
                limit: budget.max_depth,
            });
        }
        let children = match value {
            Value::Array(v) => v.len(),
            Value::Object(v) => v.len(),
            _ => 0,
        };
        if nodes.saturating_add(pending.len()).saturating_add(children) > budget.max_nodes {
            return Err(NormalizeError::BudgetExceeded {
                kind: "node",
                limit: budget.max_nodes,
            });
        }
        match value {
            Value::Array(items) => pending.extend(items.iter().map(|v| (v, depth + 1))),
            Value::Object(items) => pending.extend(items.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    Ok(nodes)
}

fn drop_iteratively(schema: Value) {
    let mut pending = vec![schema];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(items) => pending.extend(items.into_values()),
            _ => {}
        }
    }
}

/// Ceiling on generated grammar size and cumulative construction work, in bytes.
///
/// A grammar is compiled from an attacker-influenceable schema and then handed
/// to an inference backend. Without a ceiling, a schema that normalizes within
/// budget can still expand into a grammar large enough to be a problem
/// downstream.
pub const MAX_GRAMMAR_BYTES: usize = 4 * 1024 * 1024;

/// Budget on how far reference inlining may expand a schema.
///
/// Inlining a reference DAG duplicates the referenced subtree at every use, so
/// a schema whose nodes each reference the previous one twice doubles in size
/// per level. A 16-level chain expanded to 7.1 MB. These ceilings make that
/// terminate with a diagnostic instead of exhausting memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NormalizeBudget {
    /// Maximum structural Value nodes in the output and cumulative schema expansion.
    /// Input nodes, reference copies and generated fields are charged before
    /// expansion; conservative accounting can refuse a smaller final output.
    /// This is not a byte limit: string storage, allocator overhead and the
    /// bounded internal definition-index copy are not charged as output nodes.
    pub max_nodes: usize,
    /// Maximum structural nesting and reference-chain depth the normalizer will descend.
    pub max_depth: usize,
}

impl Default for NormalizeBudget {
    fn default() -> Self {
        Self {
            max_nodes: 100_000,
            max_depth: 128,
        }
    }
}

/// Why a schema could not be normalized for constrained output.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NormalizeError {
    /// A schema position contained instance data rather than an object or boolean.
    InvalidSchema,
    /// Reference inlining would overwrite a different sibling constraint.
    ///
    /// JSON Schema applies both constraints. This normalizer does not implement
    /// general intersection, so it refuses instead of choosing one.
    ConflictingReferenceSibling {
        /// The keyword requiring intersection.
        keyword: String,
    },
    /// A `$ref` pointed at a definition that does not exist.
    ///
    /// Previously the reference was left in place and `$defs` was removed
    /// anyway, producing a schema with a dangling pointer.
    UnresolvedReference {
        /// The JSON Pointer that could not be resolved.
        pointer: String,
    },
    /// A `$ref` cycle cannot be inlined.
    ///
    /// Recursive schemas are legitimate — OpenAI's structured-output contract
    /// supports them — but they cannot be expressed by inlining. Reported so
    /// the caller can send the schema with its definitions intact instead.
    ReferenceCycle {
        /// A pointer participating in the cycle.
        pointer: String,
    },
    /// Inlining exceeded the configured budget.
    BudgetExceeded {
        /// Which ceiling was hit, `"node"` or `"depth"`.
        kind: &'static str,
        /// The configured ceiling.
        limit: usize,
    },
}

impl fmt::Display for NormalizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema => write!(f, "a schema must be an object or boolean"),
            Self::ConflictingReferenceSibling { keyword } => {
                write!(
                    f,
                    "reference sibling `{keyword}` requires unsupported constraint intersection"
                )
            }
            Self::UnresolvedReference { pointer } => {
                write!(f, "unresolved reference `{pointer}`")
            }
            Self::ReferenceCycle { pointer } => {
                write!(f, "reference cycle through `{pointer}`")
            }
            Self::BudgetExceeded { kind, limit } => {
                write!(f, "schema expansion exceeded the {kind} budget of {limit}")
            }
        }
    }
}

impl std::error::Error for NormalizeError {}

mod grammar_report;
pub use grammar_report::{
    GrammarEffect, GrammarIssue, GrammarIssueScope, GrammarMode, GrammarOutput, GrammarPreservation,
};

/// Normalize a schema for provider constrained output and report observed changes.
///
/// This runs the same approximation as [`normalize_for_constrained_output_with`]
/// and then reports the structural diff between the original schema and the
/// normalized projection — exactly the input-schema evidence that
/// [`gbnf_for`] reports for [`GrammarMode::Approximate`], reusing the same
/// [`GrammarIssue`] vocabulary (`scope`, RFC 6901 `pointer`, stable `code` and
/// local `effect`) even though no grammar is compiled and no
/// compiler-omission (`GrammarIssueScope::NormalizedSchema`) issue is ever
/// produced here.
/// Reference expansion is summarized at `$ref`; changes inside an expanded
/// subtree are not exhaustively itemized. This structural diff is not a
/// reference-aware semantic comparison of the two schemas.
///
/// This is not validation. Normalization can admit instances the original
/// schema rejects — for example converting `oneOf` to `anyOf` or pruning
/// composition — and reject instances the original schema permits, by
/// sealing objects and requiring every declared property. Keep the original
/// schema for instance validation separately when its full constraints
/// matter.
pub fn normalize_for_constrained_output_with_report(
    schema: Value,
    budget: NormalizeBudget,
) -> Result<NormalizedSchema, NormalizeError> {
    // Enforce the structural budget iteratively before `Value::clone`, which
    // recurses and would otherwise allocate a second oversized tree or overflow
    // the stack on a deeply nested caller-constructed value.
    if let Err(error) = check_structure(&schema, budget) {
        drop_iteratively(schema);
        return Err(error);
    }
    let original = schema.clone();
    let normalized = normalize_for_constrained_output_with(schema, budget)?;
    let mut issues = Vec::new();
    grammar_report::normalization(&original, &normalized, "", &mut issues);
    Ok(NormalizedSchema {
        schema: normalized,
        issues,
    })
}

/// Normalized schema together with the projection issues observed while
/// producing it.
///
/// `issues` shares [`GrammarIssue`]'s vocabulary with [`GrammarOutput::issues`]
/// filtered to [`GrammarIssueScope::InputSchema`]: this report never includes
/// [`GrammarIssueScope::NormalizedSchema`] compiler-omission entries, because
/// no grammar compiler runs here. This report is not a validator: the
/// original schema must be kept for instance validation when its full
/// constraints matter.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NormalizedSchema {
    /// The normalized schema, as produced by
    /// [`normalize_for_constrained_output_with`].
    pub schema: Value,
    /// Structural diff between the original schema and `schema`.
    pub issues: Vec<GrammarIssue>,
}

/// Compile with explicit exact-subset or approximate translation policy.
///
/// Exact mode bypasses normalization. Its claim concerns decoded JSON instance
/// values, not every serialization: integers may use integer spelling, objects
/// use sorted keys, and literals use a single JSON encoding. Unsupported
/// assertions, open/optional objects, references and composition are refused.
/// Approximate mode reports observed normalization/compiler operations but
/// always retains unknown overall preservation. Validate against the original
/// schema when its full constraints matter.
pub fn gbnf_for(schema: &Value, mode: GrammarMode) -> Result<GrammarOutput, GrammarError> {
    check_structure(schema, NormalizeBudget::default())
        .map_err(|error| GrammarError::new(error.to_string()))?;
    let mut issues = Vec::new();
    let (input, normalized_schema) = match mode {
        GrammarMode::Exact => {
            grammar_report::exact(schema, "", &mut issues);
            if !issues.is_empty() {
                return Err(GrammarError {
                    message: "schema is outside the exact grammar subset".into(),
                    issues,
                });
            }
            (schema.clone(), None)
        }
        GrammarMode::Approximate => {
            let normalized =
                normalize_for_constrained_output(schema.clone()).map_err(|error| GrammarError {
                    message: error.to_string(),
                    issues: issues.clone(),
                })?;
            grammar_report::normalization(schema, &normalized, "", &mut issues);
            grammar_report::compilation(&normalized, "", &mut issues);
            (normalized.clone(), Some(normalized))
        }
    };
    let grammar = GbnfCompiler::new(input).compile().map_err(|mut error| {
        error.issues.extend(issues.clone());
        error
    })?;
    if grammar.len() > MAX_GRAMMAR_BYTES {
        return Err(GrammarError {
            message: format!("generated grammar exceeds the {MAX_GRAMMAR_BYTES}-byte ceiling"),
            issues,
        });
    }
    Ok(GrammarOutput {
        grammar,
        mode,
        issues,
        preservation: match mode {
            GrammarMode::Exact => GrammarPreservation::ExactInstanceValues,
            GrammarMode::Approximate => GrammarPreservation::Unknown,
        },
        normalized_schema,
    })
}

/// Error returned when a JSON Schema cannot be compiled into grammar text.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct GrammarError {
    message: String,
    /// Observed operations or exact-subset refusal locations before failure.
    pub issues: Vec<GrammarIssue>,
}

impl GrammarError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            issues: vec![GrammarIssue {
                scope: GrammarIssueScope::InputSchema,
                pointer: String::new(),
                code: "grammar_construction_refused",
                effect: GrammarEffect::Refused,
            }],
        }
    }
}

impl fmt::Display for GrammarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GrammarError {}

struct GbnfCompiler {
    schema: Value,
    rules: Vec<(String, String)>,
    next_rule: usize,
    work_bytes: usize,
}

impl GbnfCompiler {
    fn new(schema: Value) -> Self {
        Self {
            schema,
            rules: Vec::new(),
            next_rule: 0,
            work_bytes: 0,
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), GrammarError> {
        self.work_bytes = self.work_bytes.saturating_add(bytes);
        if self.work_bytes > MAX_GRAMMAR_BYTES {
            return Err(GrammarError::new(
                "grammar construction exceeds the byte ceiling",
            ));
        }
        Ok(())
    }

    fn literal(&mut self, value: &Value) -> Result<String, GrammarError> {
        struct Counter(usize);
        impl std::io::Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(bytes.len());
                if self.0 > MAX_GRAMMAR_BYTES {
                    return Err(std::io::Error::other(
                        "literal exceeds grammar byte ceiling",
                    ));
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut size = Counter(0);
        serde_json::to_writer(&mut size, value).map_err(|e| GrammarError::new(e.to_string()))?;
        // JSON is escaped once more for GBNF. Reserve its worst-case size
        // before either serialization allocates a literal buffer.
        self.charge(size.0.saturating_mul(2).saturating_add(2))?;
        json_literal_rule(value)
    }

    fn compile(mut self) -> Result<String, GrammarError> {
        let schema = self.schema.clone();
        let root = self.compile_schema(&schema)?;
        self.charge(root.len().saturating_add(1024))?;
        let mut grammar = String::from("root ::= space ");
        grammar.push_str(&root);
        grammar.push_str(" space\n");
        grammar.push_str("space ::= [ \\t\\n\\r]*\n");
        grammar.push_str(r#"string ::= "\"" ([^"\\\x00-\x1F] | "\\" (["\\/bfnrt] | "u" unicode))* "\""
unicode ::= [0-9a-cA-Ce-fE-F] [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F] | [dD] [0-7] [0-9a-fA-F] [0-9a-fA-F] | [dD] [89aAbB] [0-9a-fA-F] [0-9a-fA-F] "\\u" [dD] [c-fC-F] [0-9a-fA-F] [0-9a-fA-F]
"#);
        grammar.push_str("integer ::= \"-\"? ([0-9] | [1-9] [0-9]*)\n");
        grammar.push_str(
            "number ::= \"-\"? ([0-9] | [1-9] [0-9]*) (\".\" [0-9]+)? ([eE] [-+]? [0-9]+)?\n",
        );
        grammar.push_str("boolean ::= \"true\" | \"false\"\n");
        grammar.push_str("null ::= \"null\"\n");
        grammar.push_str("value ::= object | array | string | number | boolean | null\n");
        grammar.push_str("pair ::= string space \":\" space value\n");
        grammar.push_str("object ::= \"{\" space (pair (space \",\" space pair)*)? space \"}\"\n");
        grammar.push_str("array ::= \"[\" space (value (space \",\" space value)*)? space \"]\"\n");
        for (name, expr) in self.rules {
            grammar.push_str(&name);
            grammar.push_str(" ::= ");
            grammar.push_str(&expr);
            grammar.push('\n');
        }
        Ok(grammar)
    }

    fn compile_schema(&mut self, schema: &Value) -> Result<String, GrammarError> {
        // `true` and `false` are schemas, not instance values: they accept
        // every value and no value respectively.
        if let Some(accepts_anything) = schema.as_bool() {
            return if accepts_anything {
                Ok("value".to_string())
            } else {
                Err(GrammarError::new(
                    "schema `false` accepts no value, so no grammar can be generated",
                ))
            };
        }

        let Some(object) = schema.as_object() else {
            return Err(GrammarError::new(
                "GBNF requires object or boolean subschemas; tuple-form items are unsupported",
            ));
        };

        if let Some(enumeration) = object.get("enum").and_then(Value::as_array) {
            let literals = enumeration
                .iter()
                .map(|value| self.literal(value))
                .collect::<Result<Vec<_>, _>>()?;
            return join_alternatives(literals.into_iter(), "`enum`");
        }

        if let Some(const_value) = object.get("const") {
            return self.literal(const_value);
        }

        if let Some(any_of) = object.get("anyOf").and_then(Value::as_array) {
            let mut branches = Vec::with_capacity(any_of.len());
            for branch in any_of {
                // An impossible alternative contributes no accepted values.
                // Do not suppress errors from other unsupported schemas.
                if branch != &Value::Bool(false) {
                    branches.push(self.compile_schema(branch)?);
                }
            }
            return join_alternatives(branches.into_iter(), "`anyOf`");
        }

        if let Some(types) = object.get("type").and_then(Value::as_array) {
            let mut branches = Vec::with_capacity(types.len());
            for kind in types.iter().filter_map(Value::as_str) {
                self.compile_type_name(kind)?;
                let mut branch = object.clone();
                branch.insert("type".into(), Value::String(kind.into()));
                // Keywords for other types must not select the wrong branch.
                let rule = match kind {
                    "object" => self.compile_object(&branch)?,
                    "array" => self.compile_array(&branch)?,
                    _ => self.compile_type_name(kind)?,
                };
                branches.push(rule);
            }
            return join_alternatives(branches.into_iter(), "`type` array");
        }

        if is_object_schema(object) {
            return self.compile_object(object);
        }

        if schema_type_contains(object, "array") || object.contains_key("items") {
            return self.compile_array(object);
        }

        if schema_type_contains(object, "string") {
            return Ok("string".to_string());
        }
        if schema_type_contains(object, "integer") {
            return Ok("integer".to_string());
        }
        if schema_type_contains(object, "number") {
            return Ok("number".to_string());
        }
        if schema_type_contains(object, "boolean") {
            return Ok("boolean".to_string());
        }
        if schema_type_contains(object, "null") {
            return Ok("null".to_string());
        }

        Ok("value".to_string())
    }

    fn compile_object(&mut self, object: &Map<String, Value>) -> Result<String, GrammarError> {
        let mut fields = Vec::new();
        if let Some(properties) = object.get("properties").and_then(Value::as_object) {
            for (name, property_schema) in properties {
                self.charge(name.len())?;
                fields.push((name.clone(), self.compile_schema(property_schema)?));
            }
        }

        let expr = if fields.is_empty() {
            "\"{\" space \"}\"".to_string()
        } else {
            let mut parts = Vec::with_capacity(fields.len());
            for (name, rule) in fields {
                let name = self.literal(&Value::String(name))?;
                self.charge(name.len().saturating_add(rule.len()).saturating_add(32))?;
                parts.push(format!("{name} space \":\" space {rule}"));
            }
            format!(
                "\"{{\" space {} space \"}}\"",
                parts.join(" space \",\" space ")
            )
        };

        self.push_rule("object", expr)
    }

    fn compile_array(&mut self, object: &Map<String, Value>) -> Result<String, GrammarError> {
        // `items: false` forbids elements, not the empty array.
        if object.get("items") == Some(&Value::Bool(false)) {
            return self.push_rule("array", "\"[\" space \"]\"".into());
        }
        let item_rule = match object.get("items") {
            Some(items) => self.compile_schema(items)?,
            None => "value".to_string(),
        };
        self.charge(item_rule.len().saturating_mul(2).saturating_add(64))?;
        self.push_rule(
            "array",
            format!("\"[\" space ({item_rule} (space \",\" space {item_rule})*)? space \"]\""),
        )
    }

    fn compile_type_name(&mut self, kind: &str) -> Result<String, GrammarError> {
        match kind {
            "object" => Ok("object".to_string()),
            "array" => Ok("array".to_string()),
            "string" => Ok("string".to_string()),
            "integer" => Ok("integer".to_string()),
            "number" => Ok("number".to_string()),
            "boolean" => Ok("boolean".to_string()),
            "null" => Ok("null".to_string()),
            other => Err(GrammarError::new(format!(
                "unsupported JSON Schema type `{other}`"
            ))),
        }
    }

    fn push_rule(&mut self, prefix: &str, expr: String) -> Result<String, GrammarError> {
        self.charge(expr.len() + 32)?;
        self.next_rule += 1;
        let name = format!("{prefix}-{}", self.next_rule);
        self.rules.push((name.clone(), expr));
        Ok(name)
    }
}

struct ConstrainedOutputNormalizer {
    definitions: BTreeMap<String, Value>,
    budget: NormalizeBudget,
    nodes: usize,
    structural_nodes: usize,
}

impl ConstrainedOutputNormalizer {
    fn charge(&mut self, nodes: usize) -> Result<(), NormalizeError> {
        self.structural_nodes = self.structural_nodes.saturating_add(nodes);
        if self.structural_nodes > self.budget.max_nodes {
            return Err(NormalizeError::BudgetExceeded {
                kind: "node",
                limit: self.budget.max_nodes,
            });
        }
        Ok(())
    }

    fn normalize_value(
        &mut self,
        value: &mut Value,
        ref_stack: &mut Vec<String>,
        depth: usize,
    ) -> Result<(), NormalizeError> {
        self.nodes += 1;
        if self.nodes > self.budget.max_nodes {
            return Err(NormalizeError::BudgetExceeded {
                kind: "node",
                limit: self.budget.max_nodes,
            });
        }
        if depth > self.budget.max_depth || ref_stack.len() > self.budget.max_depth {
            return Err(NormalizeError::BudgetExceeded {
                kind: "depth",
                limit: self.budget.max_depth,
            });
        }

        if let Some(reference) = value.get("$ref").and_then(Value::as_str).map(str::to_owned) {
            if ref_stack.contains(&reference) {
                return Err(NormalizeError::ReferenceCycle { pointer: reference });
            }
            let Some(target) = self.definitions.get(&reference) else {
                return Err(NormalizeError::UnresolvedReference { pointer: reference });
            };
            // Account for every instance-data descendant before cloning a reference.
            let cost = measure_structure(target, self.budget, depth)?;
            self.charge(cost)?;
            let mut resolved = self.definitions[&reference].clone();
            // Compare authored constraints before normalization adds required
            // fields or removes annotations. A map overwrite is not conjunction.
            check_reference_siblings(&resolved, value)?;
            ref_stack.push(reference);
            self.normalize_value(&mut resolved, ref_stack, depth)?;
            ref_stack.pop();
            // A reference chain may expose constraints absent from its first node.
            check_reference_siblings(&resolved, value)?;
            let mut siblings = value
                .as_object_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            siblings.remove("$ref");
            siblings.remove("$defs");
            siblings.remove("definitions");
            *value = match resolved {
                Value::Bool(false) => Value::Bool(false),
                Value::Bool(true) if siblings.is_empty() => Value::Bool(true),
                Value::Bool(true) => Value::Object(siblings),
                Value::Object(mut object) => {
                    object.extend(siblings);
                    Value::Object(object)
                }
                _ => {
                    return Err(NormalizeError::UnresolvedReference {
                        pointer: "reference target is not a schema".into(),
                    })
                }
            };
            // Siblings are schemas too; normalize them after merging.
            self.normalize_value(value, ref_stack, depth)?;
            return Ok(());
        }

        match value {
            Value::Object(object) => self.normalize_object(object, ref_stack, depth),
            Value::Bool(_) => Ok(()),
            _ => Err(NormalizeError::InvalidSchema),
        }
    }

    fn normalize_object(
        &mut self,
        object: &mut Map<String, Value>,
        ref_stack: &mut Vec<String>,
        depth: usize,
    ) -> Result<(), NormalizeError> {
        if let Some(one_of) = object.remove("oneOf") {
            object.entry("anyOf".to_string()).or_insert(one_of);
        }

        // Recurse only into positions that actually hold schemas. The previous
        // implementation walked every nested object, which meant the
        // `properties` name map and the instance values under `const`,
        // `default`, `enum` and `examples` were all treated as schemas. A type
        // with a field named `title` or `default` had that field deleted, and
        // `required`/`additionalProperties` were injected into the property-name
        // map — producing an invalid or silently different schema.
        let keys: Vec<String> = object.keys().cloned().collect();
        for key in keys {
            let role = keyword_role(&key);
            if role == KeywordRole::InstanceData {
                continue;
            }
            let Some(child) = object.get_mut(&key) else {
                continue;
            };
            match role {
                KeywordRole::Schema => self.normalize_value(child, ref_stack, depth + 1)?,
                KeywordRole::SchemaOrSchemaArray => match child {
                    Value::Array(items) => {
                        for item in items {
                            self.normalize_value(item, ref_stack, depth + 2)?;
                        }
                    }
                    other => self.normalize_value(other, ref_stack, depth + 1)?,
                },
                KeywordRole::SchemaArray => {
                    if let Value::Array(items) = child {
                        for item in items {
                            self.normalize_value(item, ref_stack, depth + 2)?;
                        }
                    }
                }
                KeywordRole::SchemaMap => {
                    if let Value::Object(map) = child {
                        for (_name, schema) in map.iter_mut() {
                            self.normalize_value(schema, ref_stack, depth + 2)?;
                        }
                    }
                }
                KeywordRole::InstanceData => unreachable!("filtered above"),
            }
        }

        if is_object_schema(object) {
            // Reserve generated Value nodes before allocating names and fields.
            let properties = object.get("properties").and_then(Value::as_object);
            let property_count = properties.map_or(0, Map::len);
            let existing_count = object
                .get("required")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let generated = if properties.is_some() {
                2usize
                    .saturating_add(property_count)
                    .saturating_add(existing_count)
            } else {
                1
            };
            self.charge(generated)?;
            let generated_depth = depth
                + if property_count + existing_count > 0 {
                    2
                } else {
                    1
                };
            if generated_depth > self.budget.max_depth {
                return Err(NormalizeError::BudgetExceeded {
                    kind: "depth",
                    limit: self.budget.max_depth,
                });
            }
            let required = object
                .get("properties")
                .and_then(Value::as_object)
                .map(|properties| {
                    let mut names: BTreeSet<String> = properties.keys().cloned().collect();
                    names.extend(
                        object
                            .get("required")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned),
                    );
                    Value::Array(names.into_iter().map(Value::String).collect())
                });

            if let Some(required) = required {
                object.insert("required".to_string(), required);
            }
            object.insert("additionalProperties".to_string(), Value::Bool(false));
        }

        for key in UNSUPPORTED_STRICT_KEYS {
            object.remove(*key);
        }

        object.remove("$defs");
        object.remove("definitions");

        Ok(())
    }
}

fn check_reference_siblings(target: &Value, schema: &Value) -> Result<(), NormalizeError> {
    if let (Some(target), Some(siblings)) = (target.as_object(), schema.as_object()) {
        for (keyword, sibling) in siblings {
            if keyword == "$ref"
                || keyword == "$defs"
                || keyword == "definitions"
                || UNSUPPORTED_STRICT_KEYS.contains(&keyword.as_str())
            {
                continue;
            }
            if target
                .get(keyword)
                .is_some_and(|constraint| constraint != sibling)
            {
                return Err(NormalizeError::ConflictingReferenceSibling {
                    keyword: keyword.clone(),
                });
            }
        }
    }
    Ok(())
}

fn collect_root_definitions(schema: &Value) -> BTreeMap<String, Value> {
    let mut definitions = BTreeMap::new();
    let Some(root) = schema.as_object() else {
        return definitions;
    };

    for (container, prefix) in [("$defs", "#/$defs/"), ("definitions", "#/definitions/")] {
        if let Some(defs) = root.get(container).and_then(Value::as_object) {
            for (name, value) in defs {
                // Definition names are JSON Pointer tokens, so `/` and `~` are
                // escaped in a reference. Register the escaped spelling, which
                // is what a `$ref` actually contains.
                let escaped = name.replace('~', "~0").replace('/', "~1");
                definitions.insert(format!("{prefix}{escaped}"), value.clone());
            }
        }
    }

    definitions
}

fn is_object_schema(object: &Map<String, Value>) -> bool {
    let has_object_type = match object.get("type") {
        Some(Value::String(kind)) => kind == "object",
        Some(Value::Array(kinds)) => kinds
            .iter()
            .any(|kind| kind.as_str().is_some_and(|kind| kind == "object")),
        _ => false,
    };
    has_object_type || object.contains_key("properties")
}

fn schema_type_contains(object: &Map<String, Value>, expected: &str) -> bool {
    match object.get("type") {
        Some(Value::String(kind)) => kind == expected,
        Some(Value::Array(kinds)) => kinds
            .iter()
            .any(|kind| kind.as_str().is_some_and(|kind| kind == expected)),
        _ => false,
    }
}

fn json_literal_rule(value: &Value) -> Result<String, GrammarError> {
    serde_json::to_string(value)
        .map(|json| gbnf_literal(&json))
        .map_err(|error| GrammarError::new(format!("failed to encode JSON literal: {error}")))
}

fn gbnf_literal(value: &str) -> String {
    let mut literal = String::with_capacity(value.len() + 2);
    literal.push('"');
    for ch in value.chars() {
        match ch {
            '"' => literal.push_str("\\\""),
            '\\' => literal.push_str("\\\\"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            _ => literal.push(ch),
        }
    }
    literal.push('"');
    literal
}

/// Combine alternatives into a single GBNF expression.
///
/// The result is parenthesised whenever there is more than one branch. Without
/// grouping, `a | b` interpolated into an enclosing expression binds across the
/// whole rule: an object with an enum property compiled to
/// `object ::= "{" ... "\"Ready\"" | "\"Busy\"" space "}"`, which accepts one
/// branch with no closing brace and another with no opening one. llama.cpp
/// requires grouping or a dedicated rule for embedded alternatives.
fn join_alternatives(
    rules: impl Iterator<Item = String>,
    context: &str,
) -> Result<String, GrammarError> {
    let mut rules: Vec<String> = rules.collect();
    rules.sort();
    rules.dedup();
    match rules.len() {
        0 => Err(GrammarError::new(format!(
            "{context} has no alternatives, which cannot match any input"
        ))),
        1 => Ok(rules.pop().unwrap_or_else(|| "value".to_string())),
        _ => Ok(format!("({})", rules.join(" | "))),
    }
}

/// How a JSON Schema keyword's value should be traversed.
///
/// JSON Schema cannot be walked as generic JSON: several keywords hold
/// *instance* data rather than subschemas, and `properties` holds a map keyed
/// by user-chosen names that may collide with keyword names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeywordRole {
    /// The value is a subschema.
    Schema,
    /// The value is an array of subschemas.
    SchemaArray,
    /// The value is either a subschema or an array of subschemas.
    SchemaOrSchemaArray,
    /// The value is a map of names to subschemas.
    SchemaMap,
    /// The value is instance data or an annotation; never traverse it.
    InstanceData,
}

fn keyword_role(key: &str) -> KeywordRole {
    match key {
        "not"
        | "if"
        | "then"
        | "else"
        | "contains"
        | "propertyNames"
        | "additionalProperties"
        | "additionalItems"
        | "unevaluatedItems"
        | "unevaluatedProperties" => KeywordRole::Schema,

        // `items` is a schema in 2020-12 and may be a tuple array in earlier drafts.
        "items" => KeywordRole::SchemaOrSchemaArray,

        "allOf" | "anyOf" | "oneOf" | "prefixItems" => KeywordRole::SchemaArray,

        "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
            KeywordRole::SchemaMap
        }

        // Instance data and annotations. `const`, `default`, `enum` and
        // `examples` carry values of the described type, so a nested object
        // there is a value, not a schema.
        _ => KeywordRole::InstanceData,
    }
}

const UNSUPPORTED_STRICT_KEYS: &[&str] = &[
    "$schema",
    "$id",
    "title",
    "default",
    "examples",
    "readOnly",
    "writeOnly",
    "deprecated",
    "allOf",
    "not",
    "if",
    "then",
    "else",
    "dependentRequired",
    "dependentSchemas",
    "unevaluatedProperties",
    "patternProperties",
    "propertyNames",
    "contains",
    "prefixItems",
];

#[cfg(test)]
mod tests {
    use super::*;
    fn gbnf_for(schema: &Value) -> Result<String, GrammarError> {
        super::gbnf_for(schema, GrammarMode::Approximate).map(|output| output.grammar)
    }

    // --- schema normalization must not treat instance data as schemas
    //     (audit stop-ship #4) ---

    #[test]
    fn property_names_colliding_with_keywords_survive_normalization() {
        // A Rust type with fields named `title`, `default` or `properties` is
        // entirely ordinary. Walking the `properties` map as if it were a
        // schema deleted those fields and injected `required` /
        // `additionalProperties` into the name map.
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "title":      {"type": "string"},
                "default":    {"type": "string"},
                "properties": {"type": "string"}
            },
            "required": ["title", "default", "properties"]
        });

        let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");
        let props = normalized["properties"]
            .as_object()
            .expect("properties must remain an object");

        for field in ["title", "default", "properties"] {
            assert!(props.contains_key(field), "field `{field}` was deleted");
        }
        assert!(
            !props.contains_key("required"),
            "`required` must not be injected into the property-name map"
        );
        assert!(
            !props.contains_key("additionalProperties"),
            "`additionalProperties` must not be injected into the property-name map"
        );

        // The real schema-level keywords still get applied.
        assert_eq!(normalized["additionalProperties"], serde_json::json!(false));
    }

    #[test]
    fn instance_data_under_const_and_default_is_left_alone() {
        // Values under `const`, `default`, `enum` and `examples` are instances
        // of the described type, not subschemas.
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "object",
                    "const": {"type": "object", "title": "not a schema"}
                }
            },
            "required": ["mode"]
        });

        let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");
        let const_value = &normalized["properties"]["mode"]["const"];

        assert_eq!(
            const_value,
            &serde_json::json!({"type": "object", "title": "not a schema"}),
            "instance data under `const` must be preserved verbatim"
        );
    }

    #[test]
    fn nested_subschemas_are_still_normalized() {
        // The keyword-aware walk must not stop normalizing real subschemas.
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "inner": {
                    "type": "object",
                    "properties": {"a": {"type": "string"}}
                },
                "list": {
                    "type": "array",
                    "items": {"type": "object", "properties": {"b": {"type": "string"}}}
                }
            }
        });

        let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");
        assert_eq!(
            normalized["properties"]["inner"]["additionalProperties"],
            serde_json::json!(false)
        );
        assert_eq!(
            normalized["properties"]["list"]["items"]["additionalProperties"],
            serde_json::json!(false)
        );
    }

    // --- GBNF union/precedence defects (audit stop-ship #5) ---

    /// Returns the body of the named rule from a generated grammar.
    fn rule_body<'a>(grammar: &'a str, name: &str) -> &'a str {
        grammar
            .lines()
            .find(|line| line.starts_with(&format!("{name} ::= ")))
            .map(|line| &line[name.len() + 5..])
            .unwrap_or_else(|| panic!("rule `{name}` missing from:\n{grammar}"))
    }

    /// Every `|` in the body must sit inside parentheses. An ungrouped
    /// alternation binds across the whole rule, which is what produced a
    /// grammar accepting one branch with no closing brace.
    fn alternations_are_grouped(body: &str) -> bool {
        let mut depth = 0usize;
        let mut in_literal = false;
        let mut escaped = false;
        for ch in body.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' if in_literal => escaped = true,
                '"' => in_literal = !in_literal,
                '(' if !in_literal => depth += 1,
                ')' if !in_literal => depth = depth.saturating_sub(1),
                '|' if !in_literal && depth == 0 => return false,
                _ => {}
            }
        }
        true
    }

    #[test]
    fn enum_inside_an_object_is_grouped() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "status": {"enum": ["Ready", "Busy"]},
                "note": {"type": "string"}
            },
            "required": ["status", "note"],
            "additionalProperties": false
        });
        let grammar = gbnf_for(&schema).expect("grammar");
        let body = rule_body(&grammar, "object-1");
        assert!(
            alternations_are_grouped(body),
            "ungrouped alternation in object rule: {body}"
        );
        assert!(
            body.starts_with("\"{\""),
            "rule must open the object: {body}"
        );
        assert!(
            body.trim_end().ends_with("\"}\""),
            "rule must close the object: {body}"
        );
    }

    #[test]
    fn nullable_type_array_accepts_both_branches() {
        let schema = serde_json::json!({"type": ["string", "null"]});
        let grammar = gbnf_for(&schema).expect("grammar");
        let root = rule_body(&grammar, "root");
        assert!(root.contains("string"), "string branch missing: {root}");
        assert!(root.contains("null"), "null branch missing: {root}");
    }

    #[test]
    fn boolean_schemas_are_schemas_not_literals() {
        // `true` accepts every value...
        let grammar = gbnf_for(&serde_json::json!(true)).expect("grammar");
        assert!(
            rule_body(&grammar, "root").contains("value"),
            "schema `true` must accept any value"
        );
        // ...and `false` accepts none, so no grammar exists.
        assert!(gbnf_for(&serde_json::json!(false)).is_err());
    }

    #[test]
    fn empty_unions_are_rejected_rather_than_emitting_nothing() {
        assert!(gbnf_for(&serde_json::json!({"enum": []})).is_err());
        assert!(gbnf_for(&serde_json::json!({"anyOf": []})).is_err());
    }

    #[test]
    fn generic_strings_exclude_raw_control_characters() {
        let grammar = gbnf_for(&serde_json::json!({"type": "string"})).expect("grammar");
        assert!(
            rule_body(&grammar, "string").contains("\\x00-\\x1F"),
            "JSON forbids unescaped control characters in strings"
        );
    }

    // Fields drive the derived schema shape; the struct is never constructed.
    #[derive(Debug, JsonSchema)]
    #[allow(dead_code)]
    struct Sentiment {
        label: String,
        confidence: f64,
    }

    #[test]
    fn generates_json_schema() {
        let schema = json_schema_for::<Sentiment>();
        assert!(schema.is_object());
        let obj = schema.as_object().unwrap();
        assert!(obj.contains_key("properties"));
    }
}
