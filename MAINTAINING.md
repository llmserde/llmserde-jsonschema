# Maintaining llmserde-jsonschema

This crate generates schemas, prepares constrained schemas and compiles GBNF.
Provider request types live in [llmserde-providers](https://github.com/llmserde/llmserde-providers).
The caller owns instance validation against the original schema.

## Reviewing changes

- [src/lib.rs](src/lib.rs) handles normalization and grammar construction. Check
  that the implementation distinguishes schema positions from property names
  and instance data. Review budgets before cloning or expanding references.
- [src/grammar_report.rs](src/grammar_report.rs) checks the exact subset and
  records changes. Keep issue codes stable. A pointer must resolve against
  the correct schema for its scope.
- For a new exact-mode feature, exercise both accepted and rejected instances.
  For approximation, test which constraints change and verify that the report
  still gives unknown preservation. See [the test guide](CONTRIBUTING.md).
- Consider [compatibility](COMPATIBILITY_POLICY.md) and
  [RFC review](GOVERNANCE.md) before changing public types or defaults.

## Releasing

Check the [release inputs](release/README.md), [changelog](CHANGELOG.md)
and [CI results](https://github.com/llmserde/llmserde-jsonschema/actions/workflows/ci.yml).
Before tagging, build the package with `cargo package --locked` and try the
README examples against the extracted crate in a separate directory.
Confirm its published metadata links back to the project and API docs.

When downstream releases depend on this version, publish the schema crate first.
Consumers can then pin the reviewed commit and verify the corresponding
registry package.
