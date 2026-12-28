# Releasing unitctl

unitctl has its own versions, independent of FreeUnit. A release is a tag
`vX.Y.Z` on `main`; the "Build & Release" workflow does the rest.

## Once, before the first release

1. On crates.io, create an API token with the scope `publish-new` (and
   `publish-update`) for the crates `unitctl` and `unit-client-rs`. The names
   were free on 2026-12-23. A new crate needs one publish with a token; once
   both exist, the token can be narrowed to `publish-update`, or replaced by
   crates.io Trusted Publishing for this repository.
2. In the repository settings, under Environments, create `crates-io`, add
   the token as its secret `CARGO_REGISTRY_TOKEN`, limit its deployment
   tags to `v*`, and, if you want a last look before each publish, add
   yourself as a required reviewer.

## Each release

1. On a branch: set `version` in `unitctl/Cargo.toml`, in
   `unit-client-rs/Cargo.toml` and in the `unit-client-rs` dependency of
   unitctl; run `cargo build` so `Cargo.lock` follows. In `CHANGELOG.md`,
   turn `## [Unreleased]` into `## [X.Y.Z] - YYYY-MM-DD` and add its compare
   link at the bottom. Merge it.
2. Check it: `cargo publish --dry-run --workspace --locked` packages both
   crates and builds unitctl against the packaged library.
3. Tag the merge commit and push the tag:

   ```
   git tag -a vX.Y.Z -m "unitctl X.Y.Z" <commit>
   git push origin vX.Y.Z
   ```

The workflow then builds the binaries for every target, attests them,
creates the GitHub release with them, and publishes both crates (job
`crates`), unit-client-rs first. A tag with a suffix, such as
`v2.0.0-rc.1`, and a manual run of the workflow make a prerelease and
publish nothing to crates.io.

If the `crates` job fails after unit-client-rs went out, run
`cargo publish --locked -p unitctl` by hand for the rest: a version cannot be
published twice.

## After the release

- After 2.0.0, drop the sentence of `README.md` that sends to the binaries of
  1.37.3.
- The Homebrew tap downloads `unitctl-X.Y.Z-<target>` from the release; point
  its formula at the new version.
- The FreeUnit documentation links to the releases page of this repository.
