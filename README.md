# llmserde-jsonschema

LLMSerde parses untrusted LLM output into typed objects with an audit report.

Generate JSON Schema from Rust types and prepare schemas or grammars for constrained model output.

## Install

In a Rust project, add the [published crate](https://crates.io/crates/llmserde-jsonschema/0.1.0).

```sh
cargo add 'llmserde-jsonschema@=0.1.0'
```

Save this as `src/main.rs` and run `cargo run`.

```rust
use llmserde_jsonschema::json_schema_for;

fn main() {
    let schema = json_schema_for::<Vec<u8>>();
    assert_eq!(schema["type"], "array");
    assert_eq!(schema["items"]["type"], "integer");
    println!("{schema}");
}
```

[API documentation](https://docs.rs/llmserde-jsonschema/0.1.0/llmserde_jsonschema/) · [LLMSerde quickstarts](https://llmserde.org/getting-started.html)

## Prepare a constrained schema

For a custom type, run `cargo add schemars@1 --features derive`.

```rust
use llmserde_jsonschema::{gbnf_for, json_schema_for, normalize_for_constrained_output, GrammarMode};
use schemars::JsonSchema;

#[derive(JsonSchema)]
struct Sentiment {
    label: String,
    confidence: f64,
}

let original = json_schema_for::<Sentiment>();
let constrained = normalize_for_constrained_output(original.clone()).unwrap();
assert_eq!(constrained["additionalProperties"], false);
let output = gbnf_for(&original, GrammarMode::Approximate).unwrap();
assert!(output.grammar.contains("root ::="));
// Inspect output.issues and output.preservation; no implicit approximation.
// Keep `original` for local instance validation when its constraints matter.
```

## Contract and limits

| API | What it establishes |
|---|---|
| `json_schema_for::<T>()` | Raw schemars-generated JSON Schema; no instance validation |
| `normalize_for_constrained_output(schema)` | `Result<Value, NormalizeError>`; bounded provider-oriented **approximation**, not schema equivalence or proof of provider support |
| `normalize_for_constrained_output_with(schema, budget)` | The same approximation with explicit structural depth/node budgets |
| `normalize_for_constrained_output_with_report(schema, budget)` | `Result<NormalizedSchema, NormalizeError>`; the same approximation plus a structural diff, without compiling a grammar |
| `gbnf_for(&schema, mode)` | `Result<GrammarOutput, GrammarError>`; explicit exact-subset or approximate translation, with a 4 MiB construction/output ceiling |

Normalization seals objects and makes every declared property required, which can reject instances the original permits. It converts `oneOf` to `anyOf`, removes `allOf`, conditionals, negation, dependencies, unevaluated/pattern/property-name constraints, `contains` and `prefixItems`, which can admit instances the original rejects. Metadata is also pruned. The full removal list is `UNSUPPORTED_STRICT_KEYS` in [src/lib.rs](src/lib.rs). Other keywords may remain in the schema; that does not establish that any particular provider supports them.

Only acyclic root-local `$defs`/`definitions` references are inlined. Missing/cyclic references and budget overflow fail explicitly. Inlining refuses unequal colliding constraints rather than overwriting a referenced constraint with its sibling. This is a conservative refusal, not a general intersection solver. Boolean schemas retain their meaning; instance values in schema positions are refused. This is not complete schema meta-validation.

### Grammar modes

`GrammarMode::Exact` bypasses the lossy normalizer. It accepts only this conservative Draft 2020-12 instance-value subset:

- `true` or an empty schema; a lone `const` or nonempty `enum` (plus recognized annotations).
- One primitive `type`: string, integer, number, boolean or null.
- An explicit array type with an optional supported `items` schema; `items: false` permits only the empty array.
- An explicit object type with `additionalProperties: false`, every declared property required, and recursively supported property schemas. Optional/open objects are refused.

All unhandled keywords, bounds, cardinalities, references, composition, type arrays, dialect/vocabulary declarations and malformed supported keyword shapes are refused. The refusal's `issues` carry stable codes and input JSON Pointers. This deliberately excludes many valid schemas; it is not full schema meta-validation. Recognized annotations are title, description, `$comment`, default, examples, readOnly, writeOnly and deprecated. Property names and instance data named like keywords remain data.

Exactness means equality of **decoded JSON instance values**, not equality of wire languages or bytes. Object fields are generated in sorted order, literals use one encoding, and integers use integer spelling: `1` and `1.0` have the same JSON Schema integer value although the grammar can choose `1`. JSON Schema numbers are not limited to a particular Rust/JavaScript decoder's numeric range. Decoder limits and application validation remain separate. String escapes require valid Unicode scalar values, including correctly paired surrogates; this also corrects the approximate grammar's former lone-surrogate acceptance.

`GrammarMode::Approximate` explicitly permits provider normalization and the existing broader compiler. It can omit numeric bounds, string patterns/lengths, array lengths/uniqueness and compiler-shadowed sibling constraints. Normalization may seal objects, change required fields, rewrite `oneOf`, expand references and prune composition. `GrammarOutput.issues` distinguishes input-schema changes from normalized-schema compiler omissions using `scope`, RFC 6901 `pointer`, stable `code` and local `effect`. `normalized_schema` is included so normalized pointers can be resolved. Removed subtrees are reported at their owning keyword; the report does not invent operations inside an unvisited branch.

Approximate output **always** reports `GrammarPreservation::Unknown`, even when its issues are empty. Local effects are not a proof of global equivalence or of a monotonic relationship when constraints interact. Complete schema values are available to the caller, but this operation does not validate generated instances against the original schema. Validate that original schema separately when its full constraints matter. Deserialization, schema validation, application rules and authorization remain separate checks.

When using provider response-format types, use `llmserde_providers::schema::structured_output_for` with its `schema` feature. That wrapper uses the same approximation; it does not strengthen these guarantees. This crate does not export `structured_output_for`, `ResponseFormat`, or `JsonSchemaSpec`.

### Projection report without a grammar

`normalize_for_constrained_output_with_report(schema, budget)` runs the same
normalization as `normalize_for_constrained_output_with` and returns a
`NormalizedSchema { schema, issues }`, where `issues` is the same structural
diff `gbnf_for(..., GrammarMode::Approximate)` reports for its `InputSchema`
scope — same `scope`, RFC 6901 `pointer`, stable `code` and local `effect` —
without compiling a grammar. This is not validation: the original schema must
still be kept for instance validation when its full constraints matter.

This is not an exhaustive list of every change inside expanded references.
`reference_expanded` summarizes replacement of a `$ref`; constraints dropped
inside that referenced subtree are not necessarily itemized at their original
pointers. Keep and compare both schemas, and validate against the original.
An issue's local effect is not a proof of overall preservation.

## Verification and participation

Run `cargo test --locked`. Differential tests use an independent JSON Schema validator to check both supported preservation and the documented directions of approximation. An executable GBNF interpreter checks complete accepted/rejected inputs, including a deliberately broken grammar as a negative control.

Contributions need no proprietary runtime or maintainer account: see [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

## Contact

General questions go to [hello@llmserde.org](mailto:hello@llmserde.org).
Report suspected vulnerabilities privately to [security@llmserde.org](mailto:security@llmserde.org).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
