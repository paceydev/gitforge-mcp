# Roadmap

What ships today, what is under consideration and where the current limits are.

## Available now

Version 0.2.7 adds [interactive CI graphs](../guide/ui.md), [Streamable HTTP](../guide/http.md) and support for run URLs.
Version 0.2.6 added [GitLab pipelines, merge requests and project settings](forges.md#gitlab).
See [Getting started](../guide/getting-started.md) for installation and guided setup.
The server reports failed steps while jobs are running. It supports [Actions secrets
and variables](../tools/actions-config.md) and checks every job page before
reporting a CI verdict.

See [forge compatibility](forges.md) for version and permission requirements
and the [changelog](../development/changelog.md) for release history.

## Planned work

- The initial WinGet submission for 0.2.5 passed validation and awaits review.
  Use the [Windows ZIP](../guide/getting-started.md#windows) in the meantime.
- Read and set CI/CD variables on GitLab, and test against a real GitLab.
- Add publisher signing for Windows and Developer ID signing and notarization for macOS.
- Extend release support from pull requests and CI through release assets,
  provenance verification and Homebrew updates.

## Current limits

Duration estimates use forge-native history. Woodpecker and Jenkins forecasts
are still planned. GitHub repository settings support classic branch protection.
Repository rulesets are outside the current settings API.
