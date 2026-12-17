//! Scoped grammar translation evidence. This is not an instance validator.
use super::*;

/// Caller-selected translation policy; no implicit approximation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrammarMode {
    /// Refuse everything outside the supported equivalent instance-value subset.
    Exact,
    /// Permit the existing constrained-output normalization and compilation.
    Approximate,
}
/// Scope of an observed operation's JSON Pointer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrammarIssueScope {
    /// The caller's original schema.
    InputSchema,
    /// The normalized schema, returned with approximate output.
    NormalizedSchema,
}
/// Observed operation, without claiming its global interaction is monotonic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrammarEffect {
    /// A condition is not enforced at this location.
    Omitted,
    /// An additional condition is imposed at this location.
    Strengthened,
    /// A transformation whose overall semantic effect is not established.
    Changed,
    /// Non-assertion metadata is discarded.
    AnnotationOmitted,
    /// Translation was refused, rather than approximated.
    Refused,
}
/// Machine-usable diagnostic. Codes are stable snake_case identifiers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrammarIssue {
    /// Which schema the pointer addresses.
    pub scope: GrammarIssueScope,
    /// RFC 6901 pointer; empty means the schema root.
    pub pointer: String,
    /// Stable operation/refusal code.
    pub code: &'static str,
    /// Local observed effect, not a global equivalence claim.
    pub effect: GrammarEffect,
}
/// Explicitly scoped semantic claim.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrammarPreservation {
    /// Equivalent decoded instance values in the documented subset, not wire text.
    ExactInstanceValues,
    /// Approximate output; absence of issues cannot establish equivalence.
    Unknown,
}
/// Generated grammar and its translation evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct GrammarOutput {
    /// GBNF text.
    pub grammar: String,
    /// Explicit caller choice.
    pub mode: GrammarMode,
    /// Scoped operations; not proof of exhaustive semantic coverage.
    pub issues: Vec<GrammarIssue>,
    /// The scope and limits of the preservation claim.
    pub preservation: GrammarPreservation,
    /// Approximate compilation input, for resolving normalized-schema pointers.
    /// Exact mode bypasses normalization and returns `None`.
    pub normalized_schema: Option<Value>,
}

fn pointer(base: &str, key: &str) -> String {
    format!("{base}/{}", key.replace('~', "~0").replace('/', "~1"))
}
fn issue(
    issues: &mut Vec<GrammarIssue>,
    scope: GrammarIssueScope,
    path: String,
    code: &'static str,
    effect: GrammarEffect,
) {
    issues.push(GrammarIssue {
        scope,
        pointer: path,
        code,
        effect,
    });
}
fn annotation(key: &str) -> bool {
    matches!(
        key,
        "title"
            | "description"
            | "$comment"
            | "default"
            | "examples"
            | "readOnly"
            | "writeOnly"
            | "deprecated"
    )
}

pub(super) fn exact(schema: &Value, path: &str, issues: &mut Vec<GrammarIssue>) {
    let reject = |issues: &mut Vec<GrammarIssue>, key: &str, code| {
        issue(
            issues,
            GrammarIssueScope::InputSchema,
            if key.is_empty() {
                path.to_owned()
            } else {
                pointer(path, key)
            },
            code,
            GrammarEffect::Refused,
        )
    };
    if schema == &Value::Bool(true) {
        return;
    }
    let Some(object) = schema.as_object() else {
        reject(issues, "", "unsupported_schema_shape");
        return;
    };
    for (key, value) in object {
        let valid = match key.as_str() {
            "title" | "description" | "$comment" => value.is_string(),
            "examples" => value.is_array(),
            "readOnly" | "writeOnly" | "deprecated" => value.is_boolean(),
            _ => true,
        };
        if !valid {
            reject(issues, key, "malformed_keyword");
        }
    }
    let assertions: Vec<_> = object
        .keys()
        .filter(|k| !annotation(k))
        .map(String::as_str)
        .collect();
    if assertions.is_empty() {
        return;
    }
    if assertions == ["const"] {
        return;
    }
    if assertions == ["enum"] {
        if !object["enum"].as_array().is_some_and(|v| !v.is_empty()) {
            reject(issues, "enum", "malformed_keyword");
        }
        return;
    }
    let kind = object.get("type").and_then(Value::as_str);
    for key in &assertions {
        let supported = match kind {
            Some("object") => matches!(
                *key,
                "type" | "properties" | "required" | "additionalProperties"
            ),
            Some("array") => matches!(*key, "type" | "items"),
            Some("string" | "number" | "integer" | "boolean" | "null") => *key == "type",
            _ => false,
        };
        if !supported {
            reject(issues, key, "unsupported_exact_keyword");
        }
    }
    match kind {
        Some("object") => {
            let properties = object.get("properties").and_then(Value::as_object);
            if object.get("additionalProperties") != Some(&Value::Bool(false)) {
                reject(
                    issues,
                    "additionalProperties",
                    "exact_requires_closed_object",
                );
            }
            let names: BTreeSet<&str> = properties
                .into_iter()
                .flat_map(|p| p.keys().map(String::as_str))
                .collect();
            let required = object.get("required").and_then(Value::as_array);
            let required_names: BTreeSet<&str> = required
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if object.contains_key("properties") && properties.is_none() {
                reject(issues, "properties", "malformed_keyword");
            }
            if required_names != names
                || required.is_some_and(|r| r.len() != required_names.len())
                || (object.contains_key("required") && required.is_none())
            {
                reject(issues, "required", "exact_requires_all_declared_properties");
            }
            if let Some(properties) = properties {
                for (name, child) in properties {
                    exact(child, &pointer(&pointer(path, "properties"), name), issues);
                }
            }
        }
        Some("array") => {
            if let Some(items) = object.get("items") {
                if items != &Value::Bool(false) {
                    exact(items, &pointer(path, "items"), issues);
                }
            }
        }
        Some("string" | "number" | "integer" | "boolean" | "null") => {}
        _ => reject(issues, "type", "unsupported_exact_type"),
    }
}

fn children(schema: &Value, path: &str, visitor: &mut impl FnMut(&Value, &str)) {
    let Some(object) = schema.as_object() else {
        return;
    };
    for (key, value) in object {
        let child_path = pointer(path, key);
        match keyword_role(key) {
            KeywordRole::Schema => visitor(value, &child_path),
            KeywordRole::SchemaOrSchemaArray if !value.is_array() => visitor(value, &child_path),
            KeywordRole::SchemaArray | KeywordRole::SchemaOrSchemaArray => {
                if let Some(array) = value.as_array() {
                    for (i, v) in array.iter().enumerate() {
                        visitor(v, &pointer(&child_path, &i.to_string()));
                    }
                }
            }
            KeywordRole::SchemaMap => {
                if let Some(map) = value.as_object() {
                    for (name, v) in map {
                        visitor(v, &pointer(&child_path, name));
                    }
                }
            }
            KeywordRole::InstanceData => {}
        }
    }
}

/// Comparable shape of a `required` keyword, used to tell a pure reorder
/// apart from a real membership change (see [`normalization`]).
#[derive(Debug, PartialEq, Eq)]
enum RequiredShape<'a> {
    /// The keyword is absent.
    Absent,
    /// A well-formed `required` array: unique string entries, compared as
    /// a set so that order does not matter.
    Set(BTreeSet<&'a str>),
    /// Anything else (not an array, or an array with non-string or
    /// duplicate entries): compared by raw structural equality, matching
    /// the pre-existing (order-sensitive) handling for malformed keywords.
    Other(&'a Value),
}

/// Classifies the `required` keyword of `container` for set-aware
/// comparison. See [`RequiredShape`].
fn required_shape(container: &Map<String, Value>) -> RequiredShape<'_> {
    let Some(value) = container.get("required") else {
        return RequiredShape::Absent;
    };
    if let Some(items) = value.as_array() {
        let mut set = BTreeSet::new();
        if items
            .iter()
            .all(|item| item.as_str().is_some_and(|s| set.insert(s)))
        {
            return RequiredShape::Set(set);
        }
    }
    RequiredShape::Other(value)
}

/// Diffs an input schema against its normalized form, emitting a
/// [`GrammarIssue`] for every keyword the normalizer dropped, replaced, or
/// otherwise changed the meaning of.
///
/// `required` is compared as a *set* of member names, not as an ordered
/// array: the normalizer rewrites `required` into a sorted union, so a
/// pure reorder (e.g. `["location","days"]` -> `["days","location"]`) is
/// not reported. Array order carries no meaning for the `required`
/// keyword per JSON Schema, so a reorder alone is not a semantic change
/// and is intentionally silent here; `required_set_changed` fires only
/// when the *membership* differs (an entry was added or removed).
pub(super) fn normalization(
    schema: &Value,
    normalized: &Value,
    path: &str,
    issues: &mut Vec<GrammarIssue>,
) {
    let Some(object) = schema.as_object() else {
        return;
    };
    let Some(after) = normalized.as_object() else {
        if schema != normalized {
            issue(
                issues,
                GrammarIssueScope::InputSchema,
                path.into(),
                "schema_replaced",
                GrammarEffect::Changed,
            );
        }
        return;
    };
    for key in object.keys() {
        if !after.contains_key(key) {
            let (code, effect) = match key.as_str() {
                "$ref" => ("reference_expanded", GrammarEffect::Changed),
                "$defs" | "definitions" => {
                    ("definitions_inlined_or_removed", GrammarEffect::Changed)
                }
                "oneOf" => (
                    if object.contains_key("anyOf") {
                        "one_of_shadowed"
                    } else {
                        "one_of_to_any_of"
                    },
                    GrammarEffect::Omitted,
                ),
                _ => (
                    "normalizer_keyword_removed",
                    if annotation(key) {
                        GrammarEffect::AnnotationOmitted
                    } else {
                        GrammarEffect::Omitted
                    },
                ),
            };
            issue(
                issues,
                GrammarIssueScope::InputSchema,
                pointer(path, key),
                code,
                effect,
            );
        }
    }
    if object.get("additionalProperties") != after.get("additionalProperties") {
        issue(
            issues,
            GrammarIssueScope::InputSchema,
            pointer(path, "additionalProperties"),
            "object_sealed",
            if after.get("additionalProperties") == Some(&Value::Bool(false)) {
                GrammarEffect::Strengthened
            } else {
                GrammarEffect::Changed
            },
        );
    }
    if required_shape(object) != required_shape(after) {
        issue(
            issues,
            GrammarIssueScope::InputSchema,
            pointer(path, "required"),
            "required_set_changed",
            GrammarEffect::Changed,
        );
    }
    // Traverse only retained schema locations. Removed compositions/definitions
    // are reported at their owning keyword, not as fictitious child operations.
    children(schema, path, &mut |child, child_path| {
        let relative = &child_path[path.len()..];
        let relocated = if !object.contains_key("anyOf") {
            relative
                .strip_prefix("/oneOf/")
                .map(|tail| format!("/anyOf/{tail}"))
        } else {
            None
        };
        if let Some(normalized_child) = normalized.pointer(relocated.as_deref().unwrap_or(relative))
        {
            normalization(child, normalized_child, child_path, issues);
        }
    });
}

pub(super) fn compilation(schema: &Value, path: &str, issues: &mut Vec<GrammarIssue>) {
    let Some(object) = schema.as_object() else {
        return;
    };
    let precedence = if object.get("enum").is_some_and(Value::is_array) {
        Some("enum")
    } else if object.contains_key("const") {
        Some("const")
    } else if object.get("anyOf").is_some_and(Value::is_array) {
        Some("anyOf")
    } else {
        None
    };
    let union = object.get("type").is_some_and(Value::is_array);
    let object_branch = if union {
        schema_type_contains(object, "object")
    } else {
        is_object_schema(object)
    };
    let array_branch = if union {
        schema_type_contains(object, "array")
    } else {
        !object_branch && (schema_type_contains(object, "array") || object.contains_key("items"))
    };
    for key in object.keys() {
        let used = match precedence {
            Some(selected) => key == selected,
            None => {
                key == "type"
                    || (object_branch
                        && matches!(
                            key.as_str(),
                            "properties" | "required" | "additionalProperties"
                        ))
                    || (array_branch && key == "items")
            }
        };
        if !used {
            issue(
                issues,
                GrammarIssueScope::NormalizedSchema,
                pointer(path, key),
                if precedence.is_some() {
                    "compiler_precedence_omission"
                } else {
                    "keyword_not_compiled"
                },
                if annotation(key) {
                    GrammarEffect::AnnotationOmitted
                } else {
                    GrammarEffect::Omitted
                },
            );
        }
    }
    if let Some(selected) = precedence {
        if selected == "anyOf" {
            for (index, child) in object["anyOf"].as_array().unwrap().iter().enumerate() {
                compilation(
                    child,
                    &pointer(&pointer(path, "anyOf"), &index.to_string()),
                    issues,
                );
            }
        }
        return;
    }
    if let Some(types) = object.get("type").and_then(Value::as_array) {
        for (index, kind) in types.iter().enumerate() {
            if !kind.is_string() {
                issue(
                    issues,
                    GrammarIssueScope::NormalizedSchema,
                    pointer(&pointer(path, "type"), &index.to_string()),
                    "type_union_member_ignored",
                    GrammarEffect::Omitted,
                );
            }
        }
    } else if object.contains_key("type")
        && !object
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| {
                matches!(
                    kind,
                    "object" | "array" | "string" | "integer" | "number" | "boolean" | "null"
                )
            })
    {
        issue(
            issues,
            GrammarIssueScope::NormalizedSchema,
            pointer(path, "type"),
            "unrecognized_type_not_enforced",
            GrammarEffect::Omitted,
        );
    }
    if !union
        && ((object_branch && !schema_type_contains(object, "object"))
            || (array_branch && !schema_type_contains(object, "array")))
    {
        issue(
            issues,
            GrammarIssueScope::NormalizedSchema,
            path.into(),
            "container_type_inferred",
            GrammarEffect::Changed,
        );
    }
    if object_branch {
        let props = object.get("properties").and_then(Value::as_object);
        if object
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|r| {
                r.iter().any(|v| {
                    !v.as_str()
                        .is_some_and(|k| props.is_some_and(|p| p.contains_key(k)))
                })
            })
        {
            issue(
                issues,
                GrammarIssueScope::NormalizedSchema,
                pointer(path, "required"),
                "undeclared_required_not_compiled",
                GrammarEffect::Omitted,
            );
        }
        if let Some(props) = props {
            for (key, child) in props {
                compilation(child, &pointer(&pointer(path, "properties"), key), issues);
            }
        }
    }
    if array_branch {
        if let Some(items) = object.get("items") {
            compilation(items, &pointer(path, "items"), issues);
        }
    }
}
