# Versioning and releases

Freeside uses [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html).
A released version is identified by an annotated Git tag `vMAJOR.MINOR.PATCH`
(pre-releases: `vMAJOR.MINOR.PATCH-rc.1`) on `main`. The matching section in
[CHANGELOG.md](../CHANGELOG.md) is the release note.

Versioning applies to the Freeside program. The configuration schema, the
OpenAI-compatible API, and Splash's own versions are separate contracts and
are not encoded in the Freeside version.

## Rules

- Before `1.0.0`, `MINOR` is bumped for breaking changes or larger feature
  milestones, and `PATCH` for backwards-compatible fixes and small
  improvements. `1.0.0` is reserved for the point where the externally used
  API and configuration are considered stable.
- From `1.0.0` on, standard SemVer rules apply.
- Pre-release identifiers sort before the corresponding final release
  (`0.3.0-rc.1 < 0.3.0`). Build metadata is not part of a release version.
- Tags and published releases are immutable. If a release is broken, fix it
  and publish a new patch version instead of moving the tag.
- The version is bumped as part of the release, not for every commit.

## Single source of truth

The version in `Cargo.toml` (`[package] version`) is authoritative;
`Cargo.lock` repeats it for the local package and must be updated with it.
No other file stores the current Freeside version.

All runtime output derives from Cargo's `CARGO_PKG_VERSION`:

- `freeside --version` and the CLI help header
- `freeside doctor`
- `GET /health` (`version`)
- `GET /status` JSON (`proxy.version`) and the HTML status page header
- release artifacts created from the matching tag

The release script additionally verifies that the current commit is tagged
with the version in `Cargo.toml` before it builds or publishes anything.

## Changelog

User-visible changes are collected under `## [Unreleased]` in
[CHANGELOG.md](../CHANGELOG.md), grouped as `Added`, `Changed`, `Deprecated`,
`Removed`, `Fixed`, or `Security`. On release, that section moves to
`## [X.Y.Z] - YYYY-MM-DD` and the comparison links at the bottom are updated.

## Release checklist

1. Ensure `main` is green and contains all changes for the release.
2. Set the new version in `Cargo.toml` and update `Cargo.lock` (for example by
   running `cargo check`).
3. Move the `Unreleased` changelog entries under the new version and date,
   and update the comparison links.
4. Run the checks from the README:
   `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test`.
5. Commit the release on `main` (for example
   `chore(release): vX.Y.Z`).
6. Create an annotated tag on that commit:
   ```sh
   git tag -a vX.Y.Z -m "Freeside vX.Y.Z"
   ```
7. Push `main` and the tag, then run the release script from the tagged
   `main` commit:
   ```sh
   git push origin main vX.Y.Z
   ./scripts/release.sh
   ```
   The script requires a clean `main` checkout, an annotated tag matching
   `Cargo.toml`, and an `aarch64-apple-darwin` host. It builds the release
   binary, archives it with `README.md`, `LICENSE`, `CHANGELOG.md`, and
   `config.example.json` under `target/release-dist/`, generates
   `SHA256SUMS`, and publishes the GitHub Release with the matching changelog
   section.
8. Verify the release and its checksum file on GitHub.
