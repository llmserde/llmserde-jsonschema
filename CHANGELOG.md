# Changelog

All notable changes to `llmserde-jsonschema` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0](https://crates.io/crates/llmserde-jsonschema/0.1.0)

Standalone JSON Schema generation and constrained-output preparation, with no
dependency on `llmserde` or `llmserde-providers`.

### Added

- `json_schema_for::<T>()` generates a JSON Schema as `serde_json::Value` from
  any `schemars::JsonSchema` type.
- `normalize_for_constrained_output` and `normalize_for_constrained_output_with`
  produce a bounded, provider-oriented approximation of a schema: objects are
  sealed, declared properties become required, `oneOf` is rewritten to `anyOf`,
  and unsupported keywords are removed per `UNSUPPORTED_STRICT_KEYS`.
- `normalize_for_constrained_output_with_report` returns the normalized schema
  together with a `NormalizedSchema { schema, issues }` structural diff,
  without compiling a grammar.
- `gbnf_for(&schema, mode)` compiles a schema to a GBNF grammar.
  `GrammarMode::Exact` accepts only a conservative Draft 2020-12 instance-value
  subset and refuses everything else with pointer-carrying issue codes;
  `GrammarMode::Approximate` reuses the normalizer and always reports
  `GrammarPreservation::Unknown`.
- `NormalizeBudget` bounds structural traversal depth and node count; grammar
  construction and output are capped at 4 MiB (`MAX_GRAMMAR_BYTES`).

### Contracts

- Reference resolution inlines only acyclic root-local `$defs`/`definitions`
  and fails explicitly on missing or cyclic references and budget overflow;
  colliding sibling constraints on a `$ref`, including through reference
  chains, are refused rather than merged.
- Normalization is keyword-aware: it walks JSON Schema by keyword role rather
  than as generic JSON, so fields named like keywords (`title`, `default`,
  `properties`) survive, and instance data under
  `const`/`default`/`enum`/`examples` is preserved verbatim.
- Boolean schemas retain their meaning through references; instance values in
  schema positions are refused rather than treated as schemas.
- Grammar string escapes require valid Unicode scalar values, including
  correctly paired surrogates.
- MSRV is 1.88.

### Evidence

- Differential tests check both directions of approximation against an
  independent JSON Schema validator: supported preservation and the
  documented cases where normalization weakens or strengthens the original
  schema.
- An executable GBNF interpreter checks complete accepted/rejected inputs,
  including a deliberately malformed grammar as a negative control, and
  covers optional/open-object strengthening, compiler-shadowed sibling
  constraints, keyword-like property names, escaped JSON Pointers, and
  surrogate handling.

### Tooling

- `release/manifest.json` and `scripts/verify-release.py` pin and validate the
  sibling revisions and package version a tagged release is built from;
  `scripts/test_release.py` tests the validator itself.
