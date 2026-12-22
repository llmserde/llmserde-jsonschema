# Contributing to llmserde-jsonschema

Clone just this repository. The crate has no dependencies on sibling projects,
and all tests run locally without a provider account.

```sh
git clone https://github.com/llmserde/llmserde-jsonschema.git
cd llmserde-jsonschema
cargo test --locked --all-features
```

Use current stable Rust for development. The library supports Rust 1.88.
To check that minimum version, run `cargo +1.88 build --locked --all-features`
with the 1.88 toolchain installed.

## Report an unexpected result

Share a small synthetic schema, the crate version, the function you called and
any custom budget or grammar mode. Include an instance that shows the difference
between expected and observed behavior. Report suspected vulnerabilities
[privately](SECURITY.md).

## Choose a regression test

| If you change… | Add a case to… |
| --- | --- |
| Keywords, reference expansion, budgets or diagnostic pointers | [Schema tests](tests/schema_tests.rs) |
| The set of instances a projected schema accepts | [Differential tests](tests/schema_differential_tests.rs) |
| Grammar generation | [Executable grammar tests](tests/gbnf_executable_tests.rs) |

For a projection, check the original and the projected schema against the same
instances using the independent validator. For a grammar, supply both a complete
input that must match and one that must fail. Include the expected issue code
and JSON Pointer when a constraint changes or translation is refused.

Preserve the distinction between exact and approximate translation. Bound
work on untrusted schemas, including deeply nested values and repeated
references. For a performance fix, test the growth in work or output size
instead of relying on a timing threshold.

## Before submitting

```sh
cargo fmt --all --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo doc --locked --no-deps --all-features
```

Explain the behavior change and how your test reproduces it. Link related
pull requests if a change spans repositories. See [governance](GOVERNANCE.md)
for changes that need an RFC.

Contributions are dual-licensed under [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE).
