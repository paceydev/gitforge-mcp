# Testing

The test layers, from unit tests to real forges, and what each one guards.

```bash
cargo test                         # everything below except the real forges
scripts/contract/run-local.sh      # contract tests against real forges (needs Docker)
cargo test --test contract_github  # against github.com: opt-in, see the file for its variables
scripts/check-clean.sh             # credential patterns and any configured PRIVATE_PATTERNS
scripts/docs/build.sh              # this site, with llms.txt (needs mdbook)
```

| Layer | Where | Guards |
|---|---|---|
| Unit tests | `src/` | Verdict rules, capability thresholds, parsing, estimates. |
| Stdio and handshake | `tests/stdio.rs`, `tests/handshake.rs` | The real binary speaks MCP, on the raw wire too. |
| HTTP server | `tests/http.rs` | Who gets in, what each client may do, and what happens to a call when its client or the server goes away. |
| Fake forges | `tests/fake_forge.rs`, `fake_github.rs`, `fake_gitlab*.rs`, `fake_woodpecker.rs`, `fake_jenkins.rs`, `fake_estimates.rs` | Each tool against mocked API responses, including refusals and errors. |
| The CI graph | `tests/fake_ui.rs`, `tests/fake_estimates.rs`, `src/graph/`, `src/ui/` | What `gitforge-mcp ui` says about a run, its groups and likely finish, a workflow file and a log, whom it refuses, and that no reply has a token. |
| Recorded API replay | `tests/replay_forgejo15.rs`, `tests/fixtures/forgejo15` | Real API states that once produced a confident wrong answer. Verdicts must stay right for every one. |
| Documentation | `tests/docs.rs` | Every tool, action, parameter and command is documented here, every page is in the table of contents, and every link resolves. |
| Contract tests | `tests/contract*.rs` | What every tool reports against real Gitea, Forgejo, Woodpecker and Jenkins builds. |

## Contract tests

The contract tests run each forge release in `scripts/contract/forges.txt`
from its published binary, with checksums pinned, each with an Actions
runner (`scripts/contract/runners.txt`) that runs a workflow with a passing,
a failing, a skipped and a dependent job. For every forge they check:

1. what `forge_context` reports through the real binary: kind, version,
   user, and permissions for an admin and a read-only collaborator;
2. that the capability table is true: each version-gated feature is
   available exactly when the forge's own API description has the endpoint
   for it;
3. what the CI and pull request tools report about the real workflow run
   and an open pull request.

After the read-only checks, `tests/contract_writes.rs` exercises merges,
cancellations, reruns and the Actions secret and variable lifecycle on
each forge version. The settings suite applies and reverts changes. Woodpecker 3.20 and
Jenkins 2.580 LTS run beside Forgejo 17.

They're skipped unless `GITFORGE_CONTRACT_TARGETS` names a targets file;
`GITFORGE_CONTRACT_REQUIRED=1` turns the skip into a failure, as CI does.


## Live GitHub tests

The default suite uses mock GitHub responses. For the optional live suite,
set `GITFORGE_GITHUB_CONTRACT_REPO` to a disposable repository and provide
`GITFORGE_GITHUB_CONTRACT_TOKEN` through the environment. See
`tests/contract_github.rs` for prerequisites. Enabling
`GITFORGE_GITHUB_CONTRACT_WRITES=1` permits real repository changes.
To exercise only Actions configuration, also set
`GITFORGE_GITHUB_CONTRACT_ACTIONS=1` and run
`cargo test --test contract_github actions_configuration_matches_github`.
This test creates, replaces and deletes test secrets and variables.

## GitLab

GitLab is tested against mock responses only: `tests/fake_gitlab.rs`,
`fake_gitlab_writes.rs`, `fake_gitlab_settings.rs` and the driver's unit tests. There is no live or contract suite for it yet.

## GitHub CI and releases

The CI workflow checks changed paths, scans for secrets and builds the docs.
For pushes and pull requests with a known base, changes confined to `docs/`
and root Markdown files take the documentation-only route. Other changes,
manual runs and release tags also run formatting, Clippy, dependency checks,
the quality baseline and live forge contracts. Native jobs test and package
x64 and ARM64 builds on macOS, Linux and Windows. The `gate` job checks
the required results for the selected route.

The credential check runs `detect-secrets` against `.secrets.baseline`.
When a fixture moves, verify that only the recorded line number changed.
Review any new match before accepting it.

A `v` tag matching Cargo.toml runs the same checks again. The release workflow accepts only a commit on `main`, requires all six archives, and publishes their checksums and GitHub build attestations with the release. Platform publisher signing is planned.
