# Roadmap

What ships today, what is under consideration and where the current limits are.

## Available now

[Homebrew and GitHub Releases](../guide/getting-started.md) provide 0.2.5 with
guided setup for Claude Code and Codex. This release reports failed steps while jobs are running. It supports [Actions secrets
and variables](../tools/actions-config.md) and checks every job page before
reporting a CI verdict. The crates.io package remains at 0.2.1.

See [forge compatibility](forges.md) for version and permission requirements
and the [changelog](../development/changelog.md) for release history.

## Planned work

- Validate the WinGet package on Windows x64 and ARM64 before submitting it.
  Use the [Windows ZIP](../guide/getting-started.md#windows) in the meantime.
- Change things on GitLab as well as read them: merge requests, pipelines,
  project settings and webhooks.
- Add publisher signing for Windows and Developer ID signing and notarization for macOS.
- Extend release support from pull requests and CI through release assets,
  provenance verification and Homebrew updates.

## Current limits

Duration estimates use forge-native history. Woodpecker and Jenkins forecasts
are still planned. GitHub repository settings support classic branch protection.
Repository rulesets are outside the current settings API.
