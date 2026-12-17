//! Differential testing of `normalize_for_constrained_output`.
//!
//! Normalization exists to make a schema expressible in a provider's strict
//! structured-output subset. It must not change which instances the schema
//! accepts *within that subset* — and the only trustworthy way to check that is
//! to run both schemas through an independent validator, not to compare the
//! normalizer against itself.

use llmserde_jsonschema::normalize_for_constrained_output;
use serde_json::{json, Value};

/// Instances that a schema and its normalized form must agree on.
struct Case {
    name: &'static str,
    schema: Value,
    /// Instances valid under the original schema. Strict normalization seals
    /// objects and requires every property, so only instances that already
    /// satisfy those constraints are comparable.
    should_accept: Vec<Value>,
    should_reject: Vec<Value>,
}

fn validate(schema: &Value, instance: &Value) -> bool {
    let validator = jsonschema::validator_for(schema)
        .unwrap_or_else(|error| panic!("schema is not compilable: {error}\n{schema}"));
    validator.is_valid(instance)
}

#[test]
fn expanded_reference_report_does_not_prove_original_constraints() {
    use llmserde_jsonschema::{normalize_for_constrained_output_with_report, NormalizeBudget};
    let original = json!({"type":"object","properties":{"a":{"$ref":"#/$defs/A"}},
        "$defs":{"A":{"type":"object","properties":{"x":{"type":"string"}},
        "allOf":[{"properties":{"x":{"minLength":3}}}]}}});
    let projection =
        normalize_for_constrained_output_with_report(original.clone(), NormalizeBudget::default())
            .unwrap();
    // Independent instance oracle: the referenced allOf requires >=3 chars.
    let short = json!({"a":{"x":"ab"}});
    assert!(!validate(&original, &short));
    assert!(validate(&projection.schema, &short));
    let valid = json!({"a":{"x":"abc"}});
    assert!(validate(&original, &valid));
    assert!(validate(&projection.schema, &valid));
    assert!(projection
        .issues
        .iter()
        .any(|issue| issue.code == "reference_expanded" && issue.pointer == "/properties/a/$ref"));
    // No claim that an absent per-constraint issue establishes preservation.
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "flat object",
            schema: json!({
                "type": "object",
                "properties": {"name": {"type": "string"}, "age": {"type": "integer"}},
                "required": ["name", "age"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"name": "a", "age": 1})],
            should_reject: vec![
                json!({"name": "a"}),
                json!({"name": 1, "age": 1}),
                json!({"name": "a", "age": 1, "extra": true}),
            ],
        },
        Case {
            name: "property names colliding with keywords",
            schema: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "default": {"type": "string"},
                    "properties": {"type": "string"}
                },
                "required": ["title", "default", "properties"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"title": "t", "default": "d", "properties": "p"})],
            should_reject: vec![
                json!({"title": "t", "default": "d"}),
                json!({"title": 1, "default": "d", "properties": "p"}),
            ],
        },
        Case {
            name: "nested objects and arrays",
            schema: json!({
                "type": "object",
                "properties": {
                    "inner": {
                        "type": "object",
                        "properties": {"a": {"type": "string"}},
                        "required": ["a"],
                        "additionalProperties": false
                    },
                    "list": {"type": "array", "items": {"type": "integer"}}
                },
                "required": ["inner", "list"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"inner": {"a": "x"}, "list": [1, 2]})],
            should_reject: vec![
                json!({"inner": {}, "list": []}),
                json!({"inner": {"a": "x"}, "list": ["not an integer"]}),
            ],
        },
        Case {
            name: "enum values",
            schema: json!({
                "type": "object",
                "properties": {"status": {"enum": ["ready", "busy"]}},
                "required": ["status"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"status": "ready"}), json!({"status": "busy"})],
            should_reject: vec![json!({"status": "elsewhere"}), json!({"status": 1})],
        },
        Case {
            name: "const instance data",
            schema: json!({
                "type": "object",
                "properties": {"mode": {"const": {"kind": "fixed", "title": "not a schema"}}},
                "required": ["mode"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"mode": {"kind": "fixed", "title": "not a schema"}})],
            should_reject: vec![json!({"mode": {"kind": "other"}}), json!({"mode": "fixed"})],
        },
        Case {
            name: "references are inlined without changing meaning",
            schema: json!({
                "$defs": {"name": {"type": "string"}},
                "type": "object",
                "properties": {"who": {"$ref": "#/$defs/name"}},
                "required": ["who"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"who": "someone"})],
            should_reject: vec![json!({"who": 42}), json!({})],
        },
        Case {
            name: "anyOf branches",
            schema: json!({
                "type": "object",
                "properties": {
                    "value": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
                },
                "required": ["value"],
                "additionalProperties": false
            }),
            should_accept: vec![json!({"value": "text"}), json!({"value": 7})],
            should_reject: vec![json!({"value": true}), json!({"value": null})],
        },
    ]
}

/// The normalized schema must accept and reject exactly what the original does,
/// as judged by an independent validator.
#[test]
fn normalization_preserves_acceptance() {
    let mut failures = Vec::new();

    for case in cases() {
        let normalized = normalize_for_constrained_output(case.schema.clone())
            .unwrap_or_else(|error| panic!("{}: normalization failed: {error}", case.name));

        for instance in &case.should_accept {
            let before = validate(&case.schema, instance);
            let after = validate(&normalized, instance);
            if !before {
                failures.push(format!(
                    "{}: the case itself is wrong — {instance} is not valid under the original",
                    case.name
                ));
            } else if !after {
                failures.push(format!(
                    "{}: normalization rejected {instance}, which the original accepts\n  normalized: {normalized}",
                    case.name
                ));
            }
        }

        for instance in &case.should_reject {
            let before = validate(&case.schema, instance);
            let after = validate(&normalized, instance);
            if before {
                failures.push(format!(
                    "{}: the case itself is wrong — {instance} is valid under the original",
                    case.name
                ));
            } else if after {
                failures.push(format!(
                    "{}: normalization accepted {instance}, which the original rejects\n  normalized: {normalized}",
                    case.name
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} differential failure(s):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

/// Whatever normalization emits must still be a compilable JSON Schema.
#[test]
fn normalized_schemas_remain_compilable() {
    for case in cases() {
        let normalized = normalize_for_constrained_output(case.schema.clone())
            .unwrap_or_else(|error| panic!("{}: normalization failed: {error}", case.name));
        jsonschema::validator_for(&normalized).unwrap_or_else(|error| {
            panic!(
                "{}: normalized schema does not compile: {error}\n{normalized}",
                case.name
            )
        });
    }
}

/// Strict mode's own guarantees: sealed objects, every property required, and
/// no dangling `$defs` left behind after inlining.
#[test]
fn strict_normalization_applies_its_stated_constraints() {
    let schema = json!({
        "$defs": {"n": {"type": "string"}},
        "type": "object",
        "properties": {"a": {"type": "string"}, "b": {"$ref": "#/$defs/n"}}
    });
    let normalized = normalize_for_constrained_output(schema).expect("normalizes");

    assert_eq!(normalized["additionalProperties"], json!(false));
    let required: Vec<&str> = normalized["required"]
        .as_array()
        .expect("required is an array")
        .iter()
        .map(|v| v.as_str().expect("names are strings"))
        .collect();
    assert!(required.contains(&"a") && required.contains(&"b"));

    let text = serde_json::to_string(&normalized).expect("serializes");
    assert!(!text.contains("$ref"), "no reference may survive inlining");
    assert!(
        !text.contains("$defs"),
        "the definitions container is removed"
    );
}

/// The API promises a provider-oriented approximation, not equivalence. Keep
/// both directions of semantic change observable with an independent oracle.
#[test]
fn documented_approximation_can_weaken_and_strengthen_constraints() {
    let exclusive = json!({"oneOf":[{"type":"number"},{"type":"integer"}]});
    let approximate = normalize_for_constrained_output(exclusive.clone()).unwrap();
    assert!(!validate(&exclusive, &json!(1)));
    assert!(validate(&approximate, &json!(1)));
    assert!(validate(&exclusive, &json!(1.5)));
    assert!(validate(&approximate, &json!(1.5)));

    let optional = json!({"type":"object","properties":{"x":{"type":"integer"}}});
    let sealed = normalize_for_constrained_output(optional.clone()).unwrap();
    assert!(validate(&optional, &json!({})));
    assert!(!validate(&sealed, &json!({})));
    assert!(validate(&optional, &json!({"x":1,"extra":2})));
    assert!(!validate(&sealed, &json!({"x":1,"extra":2})));
    assert!(validate(&sealed, &json!({"x":1})));

    let conjunction = json!({"type":"integer","allOf":[{"minimum":5}]});
    let pruned = normalize_for_constrained_output(conjunction.clone()).unwrap();
    assert!(!validate(&conjunction, &json!(1)));
    assert!(validate(&pruned, &json!(1)));
}
