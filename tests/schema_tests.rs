use llmserde_jsonschema::{
    gbnf_for as compile_with_mode, json_schema_for, normalize_for_constrained_output,
};
use schemars::JsonSchema;
use serde::Deserialize;

// Fields drive the derived schema shape; the structs are never constructed.
#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct Sentiment {
    label: String,
    confidence: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct ToolAction {
    tool: String,
    args: Vec<String>,
}

#[test]
fn json_schema_for_generates_valid_schema() {
    let schema = json_schema_for::<Sentiment>();
    assert!(schema.is_object());
    let obj = schema.as_object().unwrap();
    // schemars produces a "title" key
    assert!(obj.contains_key("title") || obj.contains_key("type"));
    // Should contain properties
    let props = obj.get("properties");
    assert!(props.is_some(), "schema must have properties");
    let props = props.unwrap().as_object().unwrap();
    assert!(props.contains_key("label"));
    assert!(props.contains_key("confidence"));
}

#[test]
fn schema_contains_array_type_for_vec_field() {
    let schema = json_schema_for::<ToolAction>();
    let props = schema
        .as_object()
        .unwrap()
        .get("properties")
        .unwrap()
        .as_object()
        .unwrap();
    let args = props.get("args").unwrap().as_object().unwrap();
    assert_eq!(args.get("type").unwrap().as_str(), Some("array"));
}

#[test]
fn normalizer_seals_objects_and_requires_every_property() {
    let schema = serde_json::json!({
        "type": "object",
        "required": ["label"],
        "additionalProperties": true,
        "properties": {
            "label": { "type": "string" },
            "confidence": { "type": "number" },
            "metadata": {
                "type": "object",
                "properties": {
                    "source": { "type": "string" },
                    "score": { "type": "integer" }
                }
            }
        }
    });

    let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");

    assert_eq!(normalized["additionalProperties"], false);
    assert_eq!(
        normalized["required"],
        serde_json::json!(["confidence", "label", "metadata"])
    );
    assert_eq!(
        normalized["properties"]["metadata"]["required"],
        serde_json::json!(["score", "source"])
    );
    assert_eq!(
        normalized["properties"]["metadata"]["additionalProperties"],
        false
    );
}

#[test]
fn normalizer_inlines_root_defs_and_removes_defs_container() {
    let schema = serde_json::json!({
        "$defs": {
            "Citation": {
                "type": "object",
                "properties": {
                    "file": { "type": "string" },
                    "line": { "type": "integer" }
                }
            }
        },
        "type": "object",
        "properties": {
            "citation": { "$ref": "#/$defs/Citation" }
        }
    });

    let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");

    assert!(normalized.get("$defs").is_none());
    assert!(normalized["properties"]["citation"].get("$ref").is_none());
    assert_eq!(
        normalized["properties"]["citation"]["required"],
        serde_json::json!(["file", "line"])
    );
    assert_eq!(
        normalized["properties"]["citation"]["additionalProperties"],
        false
    );
}

#[test]
fn normalizer_prunes_unsupported_strict_keywords() {
    let schema = serde_json::json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": "Verdict",
        "type": "object",
        "default": {},
        "allOf": [{ "required": ["x"] }],
        "if": { "properties": { "kind": { "const": "a" } } },
        "then": { "required": ["a"] },
        "not": { "required": ["bad"] },
        "properties": {
            "x": {
                "type": "string",
                "default": "example",
                "examples": ["example"]
            }
        }
    });

    let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");

    for key in ["$schema", "title", "default", "allOf", "if", "then", "not"] {
        assert!(normalized.get(key).is_none(), "{key} should be pruned");
    }
    assert!(normalized["properties"]["x"].get("default").is_none());
    assert!(normalized["properties"]["x"].get("examples").is_none());
}

#[test]
fn normalizer_converts_one_of_to_any_of() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "value": {
                "oneOf": [
                    { "type": "string" },
                    { "type": "integer" }
                ]
            }
        }
    });

    let normalized = normalize_for_constrained_output(schema).expect("schema normalizes");

    assert!(normalized["properties"]["value"].get("oneOf").is_none());
    assert!(normalized["properties"]["value"]["anyOf"].is_array());
}

#[test]
fn gbnf_for_compiles_object_schema() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "label": { "type": "string" },
            "confidence": { "type": "number" }
        }
    });

    let grammar = gbnf_for(&schema).unwrap();

    assert!(grammar.contains("root ::= space object-"));
    assert!(grammar.contains("space \":\" space string"));
    assert!(grammar.contains("space \":\" space number"));
    assert!(grammar.contains("string ::="));
    assert!(grammar.contains("number ::="));
}

#[test]
fn gbnf_for_compiles_nested_arrays_and_enums() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "actions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": { "enum": ["search", "finish"] },
                        "ok": { "type": "boolean" }
                    }
                }
            }
        }
    });

    let grammar = gbnf_for(&schema).unwrap();

    assert!(grammar.contains("array-"));
    assert!(grammar.contains("\\\"search\\\""));
    assert!(grammar.contains("\\\"finish\\\""));
    assert!(grammar.contains("boolean"));
}

#[test]
fn gbnf_for_compiles_any_of() {
    let schema = serde_json::json!({
        "anyOf": [
            { "const": "skip" },
            { "type": "integer" }
        ]
    });

    let grammar = gbnf_for(&schema).unwrap();

    assert!(grammar.contains("\\\"skip\\\""));
    assert!(grammar.contains("integer"));
    assert!(grammar.contains(" | "));
}

// --- reference handling (audit stop-ship #6) ---

use llmserde_jsonschema::NormalizeError;

/// Inlining duplicates the referenced subtree at every use, so a binary
/// reference DAG doubles in size per level. Depth 16 previously produced 7.1 MB
/// with no ceiling at all.
#[test]
fn runaway_reference_expansion_is_refused() {
    let depth = 20usize;
    let mut defs = serde_json::Map::new();
    defs.insert("n0".into(), serde_json::json!({"type": "string"}));
    for i in 1..=depth {
        defs.insert(
            format!("n{i}"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "a": {"$ref": format!("#/$defs/n{}", i - 1)},
                    "b": {"$ref": format!("#/$defs/n{}", i - 1)}
                }
            }),
        );
    }
    let schema = serde_json::json!({"$ref": format!("#/$defs/n{depth}"), "$defs": defs});

    assert!(matches!(
        normalize_for_constrained_output(schema),
        Err(NormalizeError::BudgetExceeded { kind: "node", .. })
    ));
}

/// Recursive schemas are legitimate but cannot be expressed by inlining. They
/// previously left a dangling `$ref` behind after `$defs` was removed.
#[test]
fn reference_cycles_are_reported() {
    let schema = serde_json::json!({
        "$ref": "#/$defs/node",
        "$defs": {
            "node": {"type": "object", "properties": {"next": {"$ref": "#/$defs/node"}}}
        }
    });
    assert!(matches!(
        normalize_for_constrained_output(schema),
        Err(NormalizeError::ReferenceCycle { .. })
    ));
}

/// A `$ref` with no matching definition must fail closed rather than produce a
/// schema pointing at nothing.
#[test]
fn unresolved_references_are_reported_with_the_pointer() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {"x": {"$ref": "#/$defs/missing"}}
    });
    match normalize_for_constrained_output(schema) {
        Err(NormalizeError::UnresolvedReference { pointer }) => {
            assert_eq!(pointer, "#/$defs/missing");
        }
        other => panic!("expected an unresolved-reference diagnostic, got {other:?}"),
    }
}

/// Constraints written next to a `$ref` were silently discarded.
#[test]
fn sibling_constraints_survive_reference_inlining() {
    let schema = serde_json::json!({
        "$defs": {"s": {"type": "string"}},
        "type": "object",
        "properties": {"x": {"$ref": "#/$defs/s", "minLength": 3}},
        "required": ["x"]
    });
    let normalized = normalize_for_constrained_output(schema).expect("normalizes");
    assert_eq!(normalized["properties"]["x"]["type"], "string");
    assert_eq!(normalized["properties"]["x"]["minLength"], 3);
}

/// Definition names are JSON Pointer tokens, so `/` and `~` are escaped in a
/// reference. Escaping was not implemented, so such refs never resolved.
#[test]
fn json_pointer_escapes_resolve() {
    let schema = serde_json::json!({
        "$defs": {"a/b": {"type": "string"}, "c~d": {"type": "integer"}},
        "type": "object",
        "properties": {
            "x": {"$ref": "#/$defs/a~1b"},
            "y": {"$ref": "#/$defs/c~0d"}
        },
        "required": ["x", "y"]
    });
    let normalized = normalize_for_constrained_output(schema).expect("normalizes");
    assert_eq!(normalized["properties"]["x"]["type"], "string");
    assert_eq!(normalized["properties"]["y"]["type"], "integer");
}

#[test]
fn conflicting_reference_constraints_are_refused_instead_of_overwritten() {
    for (target, sibling) in [
        (
            serde_json::json!({"type":"string","minLength":5}),
            serde_json::json!({"minLength":2}),
        ),
        (
            serde_json::json!({"type":"string"}),
            serde_json::json!({"type":"integer"}),
        ),
        (
            serde_json::json!({"enum":[1,2]}),
            serde_json::json!({"enum":[2,3]}),
        ),
    ] {
        let mut schema = sibling;
        schema["$defs"] = serde_json::json!({"target": target});
        schema["$ref"] = serde_json::json!("#/$defs/target");
        assert!(
            normalize_for_constrained_output(schema.clone()).is_err(),
            "{schema}"
        );
        assert!(
            gbnf_for(&schema).is_err(),
            "grammar must not hide inlining refusal"
        );
    }
}

#[test]
fn identical_reference_constraints_and_annotation_overrides_are_supported() {
    let schema = serde_json::json!({"$defs":{"s":{"type":"string","title":"base"}},"$ref":"#/$defs/s","type":"string","title":"use"});
    assert_eq!(
        normalize_for_constrained_output(schema).unwrap(),
        serde_json::json!({"type":"string"})
    );
}

#[test]
fn instance_values_are_not_schemas() {
    for schema in [
        serde_json::json!(null),
        serde_json::json!(42),
        serde_json::json!("string"),
        serde_json::json!([]),
    ] {
        assert!(
            normalize_for_constrained_output(schema.clone()).is_err(),
            "{schema}"
        );
        assert!(gbnf_for(&schema).is_err(), "{schema}");
    }
    assert!(
        normalize_for_constrained_output(serde_json::json!({"type":"array","items":null})).is_err()
    );
    // Instance positions must remain unrestricted.
    assert!(normalize_for_constrained_output(serde_json::json!({"const":null})).is_ok());
}

#[test]
fn reference_chains_cannot_hide_a_conflicting_sibling() {
    let schema = serde_json::json!({"$defs":{"s":{"type":"string","minLength":5},"alias":{"$ref":"#/$defs/s"}},"$ref":"#/$defs/alias","minLength":2});
    assert!(
        matches!(normalize_for_constrained_output(schema), Err(NormalizeError::ConflictingReferenceSibling { keyword }) if keyword == "minLength")
    );
}

#[test]
fn tuple_items_are_refused_instead_of_compiled_as_instance_literals() {
    let tuple = serde_json::json!({"type":"array","items":[{"type":"string"},{"type":"integer"}]});
    // Legacy draft tuple schemas may be normalized but are outside GBNF scope.
    assert!(normalize_for_constrained_output(tuple.clone()).is_ok());
    assert!(gbnf_for(&tuple).is_err());
}

// Existing approximation regressions select their policy explicitly.
fn gbnf_for(schema: &serde_json::Value) -> Result<String, llmserde_jsonschema::GrammarError> {
    compile_with_mode(schema, llmserde_jsonschema::GrammarMode::Approximate)
        .map(|output| output.grammar)
}

fn count_value_nodes(root: &serde_json::Value) -> usize {
    let mut pending = vec![root];
    let mut total = 0;
    while let Some(value) = pending.pop() {
        total += 1;
        match value {
            serde_json::Value::Array(items) => pending.extend(items),
            serde_json::Value::Object(fields) => pending.extend(fields.values()),
            _ => {}
        }
    }
    total
}

#[test]
fn audit_normalizer_output_nodes_must_fit_declared_budget() {
    use serde_json::json;
    let properties: serde_json::Map<String, serde_json::Value> = (0..8)
        .map(|i| (format!("field{i}"), json!({"$ref":"#/$defs/shared"})))
        .collect();
    let schema = json!({"type":"object","properties":properties,"$defs":{"shared":{"enum":(0..32).collect::<Vec<_>>()}}});
    let mut budget = llmserde_jsonschema::NormalizeBudget::default();
    budget.max_nodes = 100;
    assert!(count_value_nodes(&schema) < budget.max_nodes);
    let result = llmserde_jsonschema::normalize_for_constrained_output_with(schema.clone(), budget);
    assert!(matches!(
        result,
        Err(llmserde_jsonschema::NormalizeError::BudgetExceeded { kind: "node", .. })
    ));
    budget.max_nodes = 1000;
    let normalized =
        llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget).unwrap();
    assert_eq!(count_value_nodes(&normalized), 285);
}

#[test]
fn expanded_instance_depth_is_checked_before_reference_copy() {
    let schema = serde_json::json!({"type":"object","properties":{"a":{"type":"object","properties":{"b":{"$ref":"#/$defs/shared"}}}},"$defs":{"shared":{"enum":[[[[0]]]]}}});
    let mut budget = llmserde_jsonschema::NormalizeBudget::default();
    budget.max_depth = 7;
    assert!(matches!(
        llmserde_jsonschema::normalize_for_constrained_output_with(schema.clone(), budget),
        Err(llmserde_jsonschema::NormalizeError::BudgetExceeded { kind: "depth", .. })
    ));
    budget.max_depth = 9;
    assert!(llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget).is_ok());
}

#[test]
fn generated_required_and_sealing_fields_consume_structural_budget() {
    let schema = serde_json::json!({"type":"object","properties":{"a":{}}});
    assert_eq!(count_value_nodes(&schema), 4);
    let mut budget = llmserde_jsonschema::NormalizeBudget::default();
    budget.max_nodes = 6;
    assert!(matches!(
        llmserde_jsonschema::normalize_for_constrained_output_with(schema.clone(), budget),
        Err(llmserde_jsonschema::NormalizeError::BudgetExceeded { kind: "node", .. })
    ));
    budget.max_nodes = 7;
    let result =
        llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget).unwrap();
    assert_eq!(count_value_nodes(&result), 7);
}

#[test]
fn structural_accounting_keeps_reference_chain_recursion_bounded() {
    let mut definitions = serde_json::Map::new();
    for i in 0..8 {
        definitions.insert(
            format!("d{i}"),
            serde_json::json!({"$ref":format!("#/$defs/d{}",i+1)}),
        );
    }
    definitions.insert("d8".into(), serde_json::json!({"type":"integer"}));
    let schema = serde_json::json!({"$ref":"#/$defs/d0","$defs":definitions});
    let mut budget = llmserde_jsonschema::NormalizeBudget::default();
    budget.max_depth = 4;
    assert!(matches!(
        llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget),
        Err(llmserde_jsonschema::NormalizeError::BudgetExceeded { kind: "depth", .. })
    ));
}

// --- normalize_for_constrained_output_with_report ---

#[test]
fn report_issues_match_gbnf_for_input_schema_issues() {
    use llmserde_jsonschema::{GrammarIssueScope, GrammarMode};

    let schemas = [
        serde_json::json!({
            "title": "Example",
            "type": "object",
            "properties": {
                "label": { "type": "string" },
                "value": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "integer" }
                    ]
                },
                "meta": {
                    "type": "object",
                    "properties": { "note": { "type": "string" } },
                    "additionalProperties": true
                }
            },
            "required": ["label"]
        }),
        serde_json::json!({
            "$defs": { "note": { "type": "string", "minLength": 1 } },
            "type": "object",
            "properties": {
                "note": { "$ref": "#/$defs/note" },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "additionalProperties": false
        }),
    ];

    for schema in schemas {
        let compiled = compile_with_mode(&schema, GrammarMode::Approximate)
            .unwrap_or_else(|error| panic!("schema must compile: {error}\n{schema}"));
        let expected: Vec<_> = compiled
            .issues
            .into_iter()
            .filter(|issue| issue.scope == GrammarIssueScope::InputSchema)
            .collect();

        let report = llmserde_jsonschema::normalize_for_constrained_output_with_report(
            schema.clone(),
            llmserde_jsonschema::NormalizeBudget::default(),
        )
        .unwrap_or_else(|error| panic!("schema must normalize: {error}\n{schema}"));

        assert_eq!(
            report.issues, expected,
            "report issues must match gbnf_for's InputSchema-scoped issues for {schema}"
        );
    }
}

#[test]
fn report_flags_sealing_and_required_changes_and_matches_normalized_schema() {
    use llmserde_jsonschema::{GrammarEffect, GrammarIssueScope};

    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "location": { "type": "string", "minLength": 1 },
            "days": { "type": "integer", "minimum": 1, "maximum": 14 }
        },
        "required": ["location"]
    });

    let budget = llmserde_jsonschema::NormalizeBudget::default();
    let report =
        llmserde_jsonschema::normalize_for_constrained_output_with_report(schema.clone(), budget)
            .expect("schema normalizes");

    let object_sealed = report
        .issues
        .iter()
        .find(|issue| issue.code == "object_sealed")
        .expect("object_sealed issue reported");
    assert_eq!(object_sealed.scope, GrammarIssueScope::InputSchema);
    assert_eq!(object_sealed.pointer, "/additionalProperties");
    assert_eq!(object_sealed.effect, GrammarEffect::Strengthened);

    let required_changed = report
        .issues
        .iter()
        .find(|issue| issue.code == "required_set_changed")
        .expect("required_set_changed issue reported");
    assert_eq!(required_changed.scope, GrammarIssueScope::InputSchema);
    assert_eq!(required_changed.pointer, "/required");
    assert_eq!(required_changed.effect, GrammarEffect::Changed);

    let normalized = llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget)
        .expect("schema normalizes");
    assert_eq!(report.schema, normalized);
}

#[test]
fn report_does_not_flag_required_reorder_as_changed() {
    // `required` already names every declared property, just not in the
    // normalizer's sorted order: the normalizer only reorders it, it does
    // not change its membership, so no `required_set_changed` issue should
    // be reported.
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "location": { "type": "string", "minLength": 1 },
            "days": { "type": "integer", "minimum": 1, "maximum": 14 }
        },
        "required": ["location", "days"]
    });

    let budget = llmserde_jsonschema::NormalizeBudget::default();
    let report =
        llmserde_jsonschema::normalize_for_constrained_output_with_report(schema.clone(), budget)
            .expect("schema normalizes");

    assert!(
        !report
            .issues
            .iter()
            .any(|issue| issue.code == "required_set_changed"),
        "reorder alone must not be reported as a required change: {:?}",
        report.issues
    );

    assert_eq!(
        report.schema.pointer("/required"),
        Some(&serde_json::json!(["days", "location"])),
        "normalized schema must still carry the sorted required array"
    );
}

#[test]
fn report_rejects_over_deep_schema_before_cloning() {
    use llmserde_jsonschema::{
        normalize_for_constrained_output_with_report, NormalizeBudget, NormalizeError,
    };

    // Far deeper than the default budget and than a test thread's stack can
    // clone recursively. Built and torn down iteratively.
    let mut schema = serde_json::Value::Null;
    for _ in 0..200_000 {
        let mut object = serde_json::Map::new();
        object.insert("items".to_owned(), schema);
        schema = serde_json::Value::Object(object);
    }
    let result = normalize_for_constrained_output_with_report(schema, NormalizeBudget::default());
    assert!(matches!(
        result,
        Err(NormalizeError::BudgetExceeded { kind: "depth", .. })
    ));
}
