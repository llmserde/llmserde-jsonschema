# Frozen release inputs

[manifest.json](manifest.json) records the package version and an empty
`siblings` map. This crate has no dependencies on other LLMSerde repositories.

Keep the version in sync with [Cargo.toml](../Cargo.toml). Run
`python3 scripts/test_release.py` from the repository root to exercise the
validator and complete the [maintainer checks](../MAINTAINING.md) before
tagging `v<version>`.

The [release workflow](../.github/workflows/release.yml) checks the tag and
manifest using `scripts/verify-release.py`. A branch dispatch fails that check.
The workflow records the tagged commit in `release-resolved.json`, builds and
tests the extracted archive and compares the package bytes again before
publishing. Registry credentials belong only in the publishing job.

The initial 0.1.0 release used an owner upload. The workflow compares its
immutable registry archive against the verified package. Later versions use
crates.io trusted publishing.
