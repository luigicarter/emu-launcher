# Repository Guidelines

## Publishing

This repository is published at https://github.com/luigicarter/emu-launcher
(public). Only the owner pushes.

- Pushes go only to that remote (`origin`): the `main` branch and `v*` release
  tags. Nothing else is pushed or uploaded anywhere.
- Releases are made only by pushing a `v<version>` tag that matches the
  `[workspace.package]` version in `Cargo.toml` (the release workflow builds and
  publishes it). The steps are in `RELEASING.md`.
- Keep the local `pre-push` hook that enforces this active when configuring
  other hooks.

## Never commit

Personal details (names, home paths, e-mail addresses), secrets, or game files.
