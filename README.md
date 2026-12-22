# llmserde-jsonschema

Generate JSON Schema from Rust types and prepare schemas or GBNF grammars
for constrained model output. Inspect what changed before sending a schema to
a provider. Keep the original schema to validate the reply.

This crate runs locally and requires no SDK. To parse a reply, try the
[LLMSerde parser](https://llmserde.org/#try).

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

## What happens to an optional field?

A document tagger returns a list of tags. Your application allows `language`
to be absent. Preparing a constrained schema makes every property required,
so the model must now include `language`, even when its value is null.

Run `cargo add schemars@1 --features derive` and replace `src/main.rs` with
the following example.

```rust
use llmserde_jsonschema::{
    json_schema_for, normalize_for_constrained_output_with_report, NormalizeBudget,
};
use schemars::JsonSchema;

#[derive(JsonSchema)]
#[allow(dead_code)] // Only the schema is needed here.
struct Document {
    tags: Vec<String>,
    language: Option<String>,
}

fn main() {
    let original = json_schema_for::<Document>();
    let projection = normalize_for_constrained_output_with_report(
        original.clone(),
        NormalizeBudget::default(),
    ).unwrap();
    assert!(projection.issues.iter().any(|issue| issue.code == "required_set_changed"));
    println!("Original required fields: {}", original["required"]);
    println!("Projected required fields: {}", projection.schema["required"]);
}
```

The required list grows from `["tags"]` to `["language","tags"]`. The report
identifies this change as `required_set_changed` at `/required`.

## Contract and limits

| API | Use it to… |
| --- | --- |
| `json_schema_for::<T>()` | Generate a raw schema from a Rust type with schemars. |
| `normalize_for_constrained_output(schema)` | Prepare a bounded approximation for constrained generation. |
| `normalize_for_constrained_output_with(schema, budget)` | Set depth and node limits for that approximation. |
| `normalize_for_constrained_output_with_report(schema, budget)` | Inspect the changed schema and its structural diff. |
| `gbnf_for(&schema, mode)` | Compile a GBNF grammar with explicit translation policy and a 4 MiB construction and output ceiling. |

Normalization can change which instances pass in either direction.

- Closing objects and requiring all declared properties can exclude valid inputs.
- Rewriting `oneOf` as `anyOf` or dropping constraints can admit invalid inputs.
  Removed keywords include `allOf`, conditionals, negation, dependencies,
  unevaluated and pattern properties, property names, `contains` and `prefixItems`.
  See `UNSUPPORTED_STRICT_KEYS` in [src/lib.rs](src/lib.rs) for the full list,
  including metadata. Check provider support for any remaining keywords.

The normalizer inlines acyclic root-local `$defs` and `definitions` references.
It rejects missing or cyclic references, unequal colliding sibling constraints
and budget overflow. It preserves boolean schemas and rejects instance values
in schema positions. Full schema meta-validation and general constraint
intersection are outside its scope.

### Grammar modes

`GrammarMode::Exact` bypasses the lossy normalizer. It accepts only this conservative Draft 2020-12 instance-value subset:

- `true` or an empty schema; a lone `const` or nonempty `enum` (plus recognized annotations).
- One primitive `type`: string, integer, number, boolean or null.
- An explicit array type with an optional supported `items` schema; `items: false` permits only the empty array.
- An explicit object type with `additionalProperties: false`, every declared property required, and recursively supported property schemas. Optional/open objects are refused.

Exact mode refuses unsupported constructs, including bounds, cardinalities,
references, composition, type arrays, dialect or vocabulary declarations and
malformed supported keywords. Refusals include stable issue codes and JSON
Pointers. Recognized annotations are `title`, `description`, `$comment`, `default`,
`examples`, `readOnly`, `writeOnly` and `deprecated`. Property names and instance
data named like keywords remain data.

Exactness compares **decoded JSON instance values**. The grammar generates
sorted object fields and one encoding per literal. For example, `1` and `1.0`
have the same JSON Schema integer value, so generating just `1` suffices.
String escapes must represent Unicode scalar values with correctly paired
surrogates. Your decoder may impose separate numeric limits.

`GrammarMode::Approximate` runs the normalizer before compilation. The compiler
can omit numeric bounds, string lengths and patterns, array length and uniqueness
constraints, and sibling constraints shadowed by a compilation branch.
Preservation is always `GrammarPreservation::Unknown`, even with no issues.

### Projection report without a grammar

Each issue records a stable `code`, an RFC 6901 `pointer`, its `scope` and a
local `effect`. The two scopes refer to different documents.

- `InputSchema` identifies normalization changes in the original schema.
  The example above collects these without compiling a grammar. A
  `reference_expanded` issue summarizes the replacement of a `$ref` and
  may omit changes inside its subtree.
- `NormalizedSchema` identifies compiler omissions in the `normalized_schema`
  returned by approximate grammar compilation. Removed branches are reported
  at their owning keyword.

Compare both schemas when constraints interact. A local effect cannot establish
overall equivalence. The provider wrapper
`llmserde_providers::schema::structured_output_for` uses the same approximation
with the [providers crate](https://github.com/llmserde/llmserde-providers)'s
`schema` feature enabled. Your application still validates the returned
instance against the original schema and decides whether to act.

## Verification and participation

Run `cargo test --locked` in this repository. Differential tests compare both
schemas with an independent validator. An executable interpreter tests complete
inputs against generated GBNF, including a deliberately broken grammar as a
negative control. See [Contributing](CONTRIBUTING.md) to add a case.

## Contact

General questions go to [hello@llmserde.org](mailto:hello@llmserde.org).
Report suspected vulnerabilities privately to [security@llmserde.org](mailto:security@llmserde.org).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
