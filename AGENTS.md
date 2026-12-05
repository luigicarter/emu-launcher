# Repository Guidelines

## Publishing

This repository is published at https://github.com/luigicarter/emu-launcher
(public). Only the owner pushes.

- Pushes go only to that remote (`origin`): the `main` branch and `v*` release
  tags. Nothing else is pushed or uploaded anywhere.
- Keep the local `pre-push` hook that enforces this active when configuring
  other hooks.

## Never commit

Personal details (names, home paths, e-mail addresses), secrets, or game files.
