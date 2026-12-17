//! Executable GBNF validation.
//!
//! The audit's point about the grammar compiler was not only that it emitted
//! bad grammars, but that the tests could not tell: they searched for
//! substrings, so a grammar that could not parse anything still passed.
//!
//! This module implements a small GBNF interpreter and *runs* the generated
//! grammars against inputs that must be accepted and inputs that must be
//! rejected. It covers the subset the compiler emits — literals, char classes,
//! sequences, alternation, groups, `*`, `+`, `?` and rule references — which is
//! enough to catch precedence, grouping and unreachable-branch defects.

use llmserde_jsonschema::{
    gbnf_for as compile_with_mode, json_schema_for, normalize_for_constrained_output,
};
use schemars::JsonSchema;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// GBNF grammar model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Node {
    Literal(String),
    /// `[a-z...]`, with `negated` for `[^...]`.
    Class {
        ranges: Vec<(char, char)>,
        negated: bool,
    },
    Reference(String),
    Sequence(Vec<Node>),
    Alternation(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: usize,
        max: Option<usize>,
    },
}

struct Grammar {
    rules: HashMap<String, Node>,
}

impl Grammar {
    /// Whether `input` is matched in full by the `root` rule.
    fn matches(&self, input: &str) -> bool {
        let chars: Vec<char> = input.chars().collect();
        let root = self.rules.get("root").expect("grammar has a root rule");
        self.match_node(root, &chars, 0, 0)
            .into_iter()
            .any(|end| end == chars.len())
    }

    /// All end positions reachable by matching `node` starting at `pos`.
    ///
    /// Returning the full set rather than the first match is what makes
    /// alternation and repetition behave correctly under backtracking.
    fn match_node(&self, node: &Node, input: &[char], pos: usize, depth: usize) -> Vec<usize> {
        if depth > 128 {
            return Vec::new();
        }
        match node {
            Node::Literal(text) => {
                let literal: Vec<char> = text.chars().collect();
                if input.len() >= pos + literal.len()
                    && input[pos..pos + literal.len()] == literal[..]
                {
                    vec![pos + literal.len()]
                } else {
                    Vec::new()
                }
            }
            Node::Class { ranges, negated } => {
                if pos >= input.len() {
                    return Vec::new();
                }
                let ch = input[pos];
                let inside = ranges.iter().any(|(lo, hi)| ch >= *lo && ch <= *hi);
                if inside != *negated {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Reference(name) => match self.rules.get(name) {
                Some(rule) => self.match_node(rule, input, pos, depth + 1),
                None => panic!("grammar references undefined rule `{name}`"),
            },
            Node::Sequence(parts) => {
                let mut positions = vec![pos];
                for part in parts {
                    let mut next = Vec::new();
                    for p in positions {
                        next.extend(self.match_node(part, input, p, depth + 1));
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        return Vec::new();
                    }
                    positions = next;
                }
                positions
            }
            Node::Alternation(branches) => {
                let mut out = Vec::new();
                for branch in branches {
                    out.extend(self.match_node(branch, input, pos, depth + 1));
                }
                out.sort_unstable();
                out.dedup();
                out
            }
            Node::Repeat { node, min, max } => {
                let mut reached = vec![pos];
                let mut frontier = vec![pos];
                let mut count = 0usize;
                while max.is_none_or(|m| count < m) {
                    let mut next = Vec::new();
                    for p in &frontier {
                        for end in self.match_node(node, input, *p, depth + 1) {
                            // A zero-width match would loop forever.
                            if end > *p {
                                next.push(end);
                            }
                        }
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        break;
                    }
                    count += 1;
                    if count >= *min {
                        reached.extend(next.iter().copied());
                    }
                    frontier = next;
                }
                if *min == 0 {
                    reached.push(pos);
                }
                reached.sort_unstable();
                reached.dedup();
                reached
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Parser for the GBNF subset the compiler emits
// ---------------------------------------------------------------------------

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    _src: &'a str,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.chars().collect(),
            pos: 0,
            _src: src,
        }
    }

    fn skip_spaces(&mut self) {
        while self.pos < self.chars.len() && matches!(self.chars[self.pos], ' ' | '\t') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn parse_alternation(&mut self) -> Node {
        let mut branches = vec![self.parse_sequence()];
        loop {
            self.skip_spaces();
            if self.peek() == Some('|') {
                self.pos += 1;
                branches.push(self.parse_sequence());
            } else {
                break;
            }
        }
        if branches.len() == 1 {
            branches.pop().expect("one branch")
        } else {
            Node::Alternation(branches)
        }
    }

    fn parse_sequence(&mut self) -> Node {
        let mut parts = Vec::new();
        loop {
            self.skip_spaces();
            match self.peek() {
                None | Some('\n') | Some('|') | Some(')') => break,
                _ => {}
            }
            let Some(atom) = self.parse_atom() else { break };
            parts.push(self.parse_postfix(atom));
        }
        if parts.len() == 1 {
            parts.pop().expect("one part")
        } else {
            Node::Sequence(parts)
        }
    }

    fn parse_postfix(&mut self, node: Node) -> Node {
        match self.peek() {
            Some('*') => {
                self.pos += 1;
                Node::Repeat {
                    node: Box::new(node),
                    min: 0,
                    max: None,
                }
            }
            Some('+') => {
                self.pos += 1;
                Node::Repeat {
                    node: Box::new(node),
                    min: 1,
                    max: None,
                }
            }
            Some('?') => {
                self.pos += 1;
                Node::Repeat {
                    node: Box::new(node),
                    min: 0,
                    max: Some(1),
                }
            }
            _ => node,
        }
    }

    fn parse_atom(&mut self) -> Option<Node> {
        match self.peek()? {
            '"' => Some(Node::Literal(self.parse_literal())),
            '[' => Some(self.parse_class()),
            '(' => {
                self.pos += 1;
                let inner = self.parse_alternation();
                self.skip_spaces();
                assert_eq!(self.peek(), Some(')'), "unbalanced group in grammar");
                self.pos += 1;
                Some(inner)
            }
            ch if ch.is_alphanumeric() || ch == '-' || ch == '_' => {
                let start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_')
                {
                    self.pos += 1;
                }
                Some(Node::Reference(
                    self.chars[start..self.pos].iter().collect(),
                ))
            }
            _ => None,
        }
    }

    fn parse_literal(&mut self) -> String {
        self.pos += 1; // opening quote
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.pos += 1;
            match ch {
                '"' => break,
                '\\' => {
                    let escaped = self.peek().expect("escape needs a character");
                    self.pos += 1;
                    out.push(unescape(escaped));
                }
                _ => out.push(ch),
            }
        }
        out
    }

    fn parse_class(&mut self) -> Node {
        self.pos += 1; // '['
        let negated = self.peek() == Some('^');
        if negated {
            self.pos += 1;
        }
        let mut ranges = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ']' {
                self.pos += 1;
                break;
            }
            let lo = self.parse_class_char();
            if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                self.pos += 1;
                let hi = self.parse_class_char();
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Node::Class { ranges, negated }
    }

    fn parse_class_char(&mut self) -> char {
        let ch = self.peek().expect("character class ended early");
        self.pos += 1;
        if ch == '\\' {
            let escaped = self.peek().expect("escape needs a character");
            self.pos += 1;
            if escaped == 'x' {
                let mut hex = String::new();
                for _ in 0..2 {
                    if let Some(h) = self.peek() {
                        hex.push(h);
                        self.pos += 1;
                    }
                }
                return char::from_u32(u32::from_str_radix(&hex, 16).unwrap_or(0)).unwrap_or('\0');
            }
            return unescape(escaped);
        }
        ch
    }
}

fn unescape(ch: char) -> char {
    match ch {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        other => other,
    }
}

fn parse_grammar(source: &str) -> Grammar {
    let mut rules = HashMap::new();
    for line in source.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, body)) = line.split_once("::=") else {
            continue;
        };
        let mut parser = Parser::new(body);
        rules.insert(name.trim().to_owned(), parser.parse_alternation());
    }
    Grammar { rules }
}

// ---------------------------------------------------------------------------
// Grammars are executed, not inspected
// ---------------------------------------------------------------------------

// Variants/fields drive the derived schema shape; neither type is constructed.
#[derive(JsonSchema)]
#[allow(dead_code)]
enum Status {
    Ready,
    Busy,
}

#[derive(JsonSchema)]
#[allow(dead_code)]
struct WithEnum {
    status: Status,
    note: String,
}

fn grammar_for<T: JsonSchema>() -> Grammar {
    let schema = normalize_for_constrained_output(json_schema_for::<T>()).expect("normalizes");
    parse_grammar(&gbnf_for(&schema).expect("compiles"))
}

/// The defect the audit found: an ungrouped alternation inside an object rule
/// made the grammar accept `{"note":"x","status":"Ready"` with no closing
/// brace, and `"Busy" }` with no opening one.
#[test]
fn enum_inside_object_accepts_only_complete_objects() {
    let grammar = grammar_for::<WithEnum>();

    assert!(grammar.matches(r#"{"note": "x", "status": "Ready"}"#));
    assert!(grammar.matches(r#"{"note": "x", "status": "Busy"}"#));

    // The two malformed branches an ungrouped alternation would admit.
    assert!(
        !grammar.matches(r#"{"note": "x", "status": "Ready""#),
        "a missing closing brace must be rejected"
    );
    assert!(
        !grammar.matches(r#""Busy" }"#),
        "a bare branch with no object prefix must be rejected"
    );
    // And a value outside the enum.
    assert!(!grammar.matches(r#"{"note": "x", "status": "Elsewhere"}"#));
}

#[test]
fn nullable_type_array_accepts_both_branches_at_runtime() {
    let schema = serde_json::json!({"type": ["string", "null"]});
    let grammar = parse_grammar(&gbnf_for(&schema).expect("compiles"));

    assert!(grammar.matches(r#""text""#));
    assert!(grammar.matches("null"));
    assert!(!grammar.matches("123"));
}

#[test]
fn generated_string_rule_rejects_raw_control_characters() {
    let schema = serde_json::json!({"type": "string"});
    let grammar = parse_grammar(&gbnf_for(&schema).expect("compiles"));

    assert!(grammar.matches(r#""ok""#));
    assert!(grammar.matches(r#""with \"escape\"""#));
    // A raw newline inside a string is invalid JSON.
    assert!(
        !grammar.matches("\"bad\nnewline\""),
        "unescaped control characters must be rejected"
    );
}

#[test]
fn every_referenced_rule_is_defined() {
    // A dangling reference panics inside `match_node`; matching any input
    // exercises the reachable graph.
    let grammar = grammar_for::<WithEnum>();
    let _ = grammar.matches(r#"{"note": "x", "status": "Ready"}"#);
}

/// Proves the validator above has teeth.
///
/// This is the grammar the compiler emitted *before* the grouping fix, written
/// out by hand. If the interpreter cannot tell it apart from the fixed one,
/// none of the tests in this file mean anything.
#[test]
fn the_validator_rejects_the_previously_emitted_broken_grammar() {
    let broken = r#"root ::= space object-1 space
space ::= [ \t\n\r]*
string ::= "\"" ([^"\\] | "\\" (["\\/bfnrt]))* "\""
object-1 ::= "{" space "\"note\"" space ":" space string space "," space "\"status\"" space ":" space "\"Busy\"" | "\"Ready\"" space "}"
"#;
    let grammar = parse_grammar(broken);

    // The ungrouped alternation splits the whole rule, so a complete object is
    // *not* matched...
    assert!(
        !grammar.matches(r#"{"note": "x", "status": "Ready"}"#),
        "the broken grammar should not accept a complete object"
    );
    // ...while the two malformed branches are.
    assert!(
        grammar.matches(r#"{"note": "x", "status": "Busy""#),
        "the broken grammar accepts a branch with no closing brace"
    );
    assert!(
        grammar.matches(r#""Ready" }"#),
        "the broken grammar accepts a branch with no object prefix"
    );
}

#[test]
fn nullable_containers_keep_both_branches_and_constraints() {
    for (schema, accepted, rejected) in [
        (
            serde_json::json!({"type":["array","null"],"items":{"type":"string"}}),
            "[\"x\"]",
            "[1]",
        ),
        (
            serde_json::json!({"type":["object","null"],"properties":{"x":{"type":"string"}}}),
            "{\"x\":\"ok\"}",
            "{\"x\":1}",
        ),
    ] {
        let grammar = parse_grammar(&gbnf_for(&schema).unwrap());
        assert!(grammar.matches("null"));
        assert!(grammar.matches(accepted));
        assert!(!grammar.matches(rejected));
    }
}

#[test]
fn boolean_references_remain_schemas() {
    let never = serde_json::json!({"$defs":{"never":false},"$ref":"#/$defs/never"});
    assert_eq!(
        normalize_for_constrained_output(never.clone()).unwrap(),
        serde_json::json!(false)
    );
    assert!(gbnf_for(&never).is_err());
    let any = serde_json::json!({"$defs":{"any":true},"$ref":"#/$defs/any"});
    let grammar = parse_grammar(&gbnf_for(&any).unwrap());
    assert!(grammar.matches("42"));
    assert!(grammar.matches("null"));
    let sibling = serde_json::json!({"$defs":{"any":true},"$ref":"#/$defs/any","type":"object","properties":{"x":{"type":"string"}}});
    let normalized = normalize_for_constrained_output(sibling).unwrap();
    assert_eq!(normalized["required"], serde_json::json!(["x"]));
    assert_eq!(normalized["additionalProperties"], false);
}

#[test]
fn depth_budget_counts_structural_descent_without_references() {
    let mut budget = llmserde_jsonschema::NormalizeBudget::default();
    budget.max_depth = 2;
    let schema = serde_json::json!({"type":"array","items":{"type":"array","items":{"type":"array","items":{"type":"string"}}}});
    assert!(matches!(
        llmserde_jsonschema::normalize_for_constrained_output_with(schema, budget),
        Err(llmserde_jsonschema::NormalizeError::BudgetExceeded { kind: "depth", .. })
    ));
}

#[test]
fn grammar_budget_refuses_large_literals_and_wide_schemas() {
    let huge = serde_json::json!({"const":"x".repeat(llmserde_jsonschema::MAX_GRAMMAR_BYTES)});
    assert!(gbnf_for(&huge).unwrap_err().to_string().contains("ceiling"));
    let variants: Vec<_> = (0..5000)
        .map(|i| serde_json::json!(format!("{i}{}", "x".repeat(512))))
        .collect();
    let wide = serde_json::json!({"enum":variants});
    assert!(gbnf_for(&wide).unwrap_err().to_string().contains("ceiling"));
}

#[test]
fn false_union_branch_does_not_refuse_a_satisfiable_union() {
    let schema = serde_json::json!({"anyOf":[false,{"type":"string"}]});
    let grammar = parse_grammar(&gbnf_for(&schema).unwrap());
    assert!(grammar.matches("\"yes\""));
    assert!(!grammar.matches("false"));
    assert!(!grammar.matches("1"));
    assert!(gbnf_for(&serde_json::json!({"anyOf":[false,false]})).is_err());
}

#[test]
fn false_items_still_allows_an_empty_array() {
    let grammar =
        parse_grammar(&gbnf_for(&serde_json::json!({"type":"array","items":false})).unwrap());
    assert!(grammar.matches("[]"));
    assert!(grammar.matches("[ ]"));
    assert!(!grammar.matches("[false]"));
    assert!(!grammar.matches("[1]"));
}

#[test]
fn grammar_approximation_does_not_claim_numeric_or_length_validation() {
    for (schema, allowed, outside_constraint) in [
        (serde_json::json!({"type":"integer","minimum":5}), "6", "1"),
        (
            serde_json::json!({"type":"string","minLength":3}),
            "\"long\"",
            "\"x\"",
        ),
        (
            serde_json::json!({"type":"array","minItems":1,"items":{"type":"integer"}}),
            "[1]",
            "[]",
        ),
    ] {
        let validator = jsonschema::validator_for(&schema).unwrap();
        let grammar = parse_grammar(&gbnf_for(&schema).unwrap());
        assert!(validator.is_valid(&serde_json::from_str::<serde_json::Value>(allowed).unwrap()));
        assert!(!validator
            .is_valid(&serde_json::from_str::<serde_json::Value>(outside_constraint).unwrap()));
        assert!(grammar.matches(allowed));
        assert!(
            grammar.matches(outside_constraint),
            "documented unsupported constraint changed"
        );
    }
}

// Existing approximation regressions select their policy explicitly.
fn gbnf_for(schema: &serde_json::Value) -> Result<String, llmserde_jsonschema::GrammarError> {
    compile_with_mode(schema, llmserde_jsonschema::GrammarMode::Approximate)
        .map(|output| output.grammar)
}

#[test]
fn exact_subset_agrees_with_independent_instance_validation() {
    use llmserde_jsonschema::{GrammarMode, GrammarPreservation};
    use serde_json::json;
    let schemas = [
        json!(true),
        json!({}),
        json!({"type":"integer"}),
        json!({"type":"string"}),
        json!({"type":"number"}),
        json!({"type":"boolean"}),
        json!({"type":"null"}),
        json!({"const":{"title":"☃","n":1}}),
        json!({"enum":[null,1,"x",[2]]}),
        json!({"type":"array","items":{"type":"integer"}}),
        json!({"type":"array","items":false}),
        json!({"type":"object","properties":{"a":{"type":"integer"}},"required":["a"],"additionalProperties":false}),
    ];
    let values = [
        json!(null),
        json!(true),
        json!(false),
        json!(-1),
        json!(1),
        json!(999),
        json!(1.5),
        json!("x"),
        json!("☃"),
        json!([]),
        json!([1, 2]),
        json!([2]),
        json!(["x"]),
        json!({}),
        json!({"a":1}),
        json!({"a":"x"}),
        json!({"a":1,"extra":true}),
        json!({"title":"☃","n":1}),
    ];
    for schema in schemas {
        let out = compile_with_mode(&schema, GrammarMode::Exact).unwrap();
        assert_eq!(out.preservation, GrammarPreservation::ExactInstanceValues);
        assert!(out.issues.is_empty());
        assert!(out.normalized_schema.is_none());
        let grammar = parse_grammar(&out.grammar);
        let validator = jsonschema::validator_for(&schema).unwrap();
        for value in &values {
            assert_eq!(
                grammar.matches(&value.to_string()),
                validator.is_valid(value),
                "schema={schema}, value={value}"
            );
        }
    }
}

#[test]
fn bounds_and_cardinalities_require_explicit_approximation() {
    use llmserde_jsonschema::{GrammarEffect, GrammarMode, GrammarPreservation};
    use serde_json::json;
    for (schema, rejected, paths) in [
        (
            json!({"type":"integer","minimum":0,"maximum":10}),
            vec![json!(-1), json!(999)],
            vec!["/minimum", "/maximum"],
        ),
        (
            json!({"type":"array","items":{"type":"integer"},"minItems":1,"maxItems":2}),
            vec![json!([]), json!([1, 2, 3])],
            vec!["/minItems", "/maxItems"],
        ),
    ] {
        let err = compile_with_mode(&schema, GrammarMode::Exact).unwrap_err();
        for path in &paths {
            assert!(err
                .issues
                .iter()
                .any(|i| i.pointer == *path && i.code == "unsupported_exact_keyword"));
        }
        let out = compile_with_mode(&schema, GrammarMode::Approximate).unwrap();
        assert_eq!(out.preservation, GrammarPreservation::Unknown);
        for path in &paths {
            assert!(out
                .issues
                .iter()
                .any(|i| i.pointer == *path && i.effect == GrammarEffect::Omitted));
        }
        let validator = jsonschema::validator_for(&schema).unwrap();
        let grammar = parse_grammar(&out.grammar);
        for value in rejected {
            assert!(!validator.is_valid(&value));
            assert!(grammar.matches(&value.to_string()));
        }
    }
}

#[test]
fn object_strengthening_and_sibling_omission_have_scoped_reports() {
    use llmserde_jsonschema::{GrammarEffect, GrammarIssueScope, GrammarMode};
    use serde_json::json;
    let schema = json!({"type":"object","properties":{"a/b~":{"type":"integer","minimum":0}}});
    assert!(compile_with_mode(&schema, GrammarMode::Exact).is_err());
    let out = compile_with_mode(&schema, GrammarMode::Approximate).unwrap();
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/additionalProperties" && i.effect == GrammarEffect::Strengthened));
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/required" && i.scope == GrammarIssueScope::InputSchema));
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/properties/a~1b~0/minimum" && i.effect == GrammarEffect::Omitted));
    let validator = jsonschema::validator_for(&schema).unwrap();
    let grammar = parse_grammar(&out.grammar);
    assert!(validator.is_valid(&json!({})));
    assert!(!grammar.matches("{}"));
    assert!(validator.is_valid(&json!({"a/b~":1,"extra":2})));
    assert!(!grammar.matches(r#"{"a/b~":1,"extra":2}"#));
    let schema = json!({"enum":[-1],"minimum":0,"type":"integer"});
    assert!(compile_with_mode(&schema, GrammarMode::Exact).is_err());
    let out = compile_with_mode(&schema, GrammarMode::Approximate).unwrap();
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/minimum" && i.code == "compiler_precedence_omission"));
    assert!(parse_grammar(&out.grammar).matches("-1"));
    assert!(!jsonschema::validator_for(&schema)
        .unwrap()
        .is_valid(&json!(-1)));
}

#[test]
fn exact_refusals_and_metadata_do_not_confuse_property_names() {
    use llmserde_jsonschema::GrammarMode;
    use serde_json::json;
    for schema in [
        json!({"type":["integer","null"]}),
        json!({"$schema":"unknown"}),
        json!({"$ref":"#"}),
        json!({"allOf":[true]}),
        json!({"type":"integer","vendorKeyword":1}),
        json!({"type":42}),
        json!({"type":"array","items":[]}),
        json!({"type":"object","properties":false}),
        json!({"type":"string","title":42}),
    ] {
        assert!(
            !compile_with_mode(&schema, GrammarMode::Exact)
                .unwrap_err()
                .issues
                .is_empty(),
            "{schema}"
        );
    }
    let schema = json!({"type":"object","title":"metadata","properties":{"minimum":{"type":"integer"},"title":{"const":"name"}},"required":["minimum","title"],"additionalProperties":false});
    let out = compile_with_mode(&schema, GrammarMode::Exact).unwrap();
    assert!(out.issues.is_empty());
    assert!(parse_grammar(&out.grammar).matches(r#"{"minimum":1,"title":"name"}"#));
    let approximation = compile_with_mode(&schema, GrammarMode::Approximate).unwrap();
    assert!(!approximation
        .issues
        .iter()
        .any(|i| i.pointer == "/properties/minimum" || i.pointer == "/properties/title"));
}

#[test]
fn normalizer_composition_and_unknown_preservation_are_visible() {
    use llmserde_jsonschema::{GrammarMode, GrammarPreservation};
    use serde_json::json;
    let schema = json!({"oneOf":[{"type":"integer"},{"type":"number"}],"not":{"const":1}});
    let out = compile_with_mode(&schema, GrammarMode::Approximate).unwrap();
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/oneOf" && i.code == "one_of_to_any_of"));
    assert!(out
        .issues
        .iter()
        .any(|i| i.pointer == "/not" && i.code == "normalizer_keyword_removed"));
    assert!(parse_grammar(&out.grammar).matches("1"));
    assert!(!jsonschema::validator_for(&schema)
        .unwrap()
        .is_valid(&json!(1)));
    let out = compile_with_mode(&json!({"type":"integer"}), GrammarMode::Approximate).unwrap();
    assert!(out.issues.is_empty());
    assert_eq!(out.preservation, GrammarPreservation::Unknown);
    // Integer schema equality is over values, not all original spellings.
    let out = compile_with_mode(&json!({"type":"integer"}), GrammarMode::Exact).unwrap();
    assert!(jsonschema::validator_for(&json!({"type":"integer"}))
        .unwrap()
        .is_valid(&json!(1.0)));
    assert!(parse_grammar(&out.grammar).matches("1"));
    assert!(!parse_grammar(&out.grammar).matches("1.0"));
}

#[test]
fn grammar_unicode_escapes_must_decode_to_valid_strings() {
    use llmserde_jsonschema::GrammarMode;
    for mode in [GrammarMode::Exact, GrammarMode::Approximate] {
        let out = compile_with_mode(&serde_json::json!({"type":"string"}), mode).unwrap();
        let grammar = parse_grammar(&out.grammar);
        for raw in [r#""\ud800""#, r#""\udfff""#, r#""\ud800\u0000""#] {
            assert!(serde_json::from_str::<serde_json::Value>(raw).is_err());
            assert!(!grammar.matches(raw), "{raw}");
        }
        for raw in [
            r#""\u0000""#,
            r#""\ud7ff""#,
            r#""\ue000""#,
            r#""\ud800\udc00""#,
            r#""\uDBFF\uDFFF""#,
        ] {
            assert!(serde_json::from_str::<serde_json::Value>(raw).is_ok());
            assert!(grammar.matches(raw), "{raw}");
        }
    }
}

#[test]
fn both_modes_keep_depth_and_grammar_budgets() {
    use llmserde_jsonschema::GrammarMode;
    let mut deep = serde_json::json!({"type":"integer"});
    for _ in 0..150 {
        deep = serde_json::json!({"type":"array","items":deep});
    }
    let large = serde_json::json!({"const":"x".repeat(llmserde_jsonschema::MAX_GRAMMAR_BYTES)});
    for mode in [GrammarMode::Exact, GrammarMode::Approximate] {
        assert!(compile_with_mode(&deep, mode).is_err());
        let err = compile_with_mode(&large, mode).unwrap_err();
        assert!(err.to_string().contains("ceiling"));
        assert!(!err.issues.is_empty());
    }
}
