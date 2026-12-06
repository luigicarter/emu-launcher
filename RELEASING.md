# Releasing

A release is made only by pushing a version tag.

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (let `Cargo.lock`
   follow) and commit.
2. `git tag v<version>` (for example `git tag v0.2.0`).
3. `git push origin main v<version>`.

The workflow in `.github/workflows/release.yml` checks that the tag is `v` plus
the `Cargo.toml` version, runs `cargo test --workspace --locked`, builds
`cargo build --release --locked -p emu-launcher` and publishes the release with
`emu-launcher.exe` attached. GitHub adds the file's SHA-256 digest, which the
launcher requires. Running launchers offer the update at their next start.
