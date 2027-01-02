# The command line

Everything the server does also works as a command, for checking a setup, for scripts, and for waiting on CI in the background.

Every command takes the options in [Configuration](configuration.md#options):
`--dir`, `--remote`, `--config` and `--read-only`, before or after the
command's name.

## `gitforge-mcp --licenses`

Print the third-party notices embedded in the executable without a checkout,
credentials or network access. The same text ships as `THIRD-PARTY-NOTICES.txt`
in each release archive.

## `gitforge-mcp`

With no command (or `serve`), it serves MCP over stdio. This is what agents
run. stdout carries the protocol, and logs go to stderr.

## Additional repositories

For stdio (`serve`) and `call`, repeat `--allow-repo ALIAS=URL` to give the
client access to specific additional repositories. Use unique aliases made
of ASCII letters, digits, underscores and hyphens. Supply a complete HTTP(S)
repository URL without credentials, a query or a fragment. Prefer HTTPS.

```bash
gitforge-mcp serve --allow-repo upstream=https://example.com/acme/widgets
gitforge-mcp call forge_context '{"repository":"upstream"}' --allow-repo upstream=https://example.com/acme/widgets
```

Every tool accepts the optional `repository` argument when aliases are configured.
Pass the alias on **each** call. Omitting it uses the original checkout.
A URL or unknown alias in a tool call is rejected. The tool list covers
the configured repositories together. Call `forge_context` with an alias to
check that target's permissions. Each repository uses its own probe and
the credentials configured for its host. The additional targets have no
checkout, so specify a head branch for PR creation and a branch, full SHA
or run for CI. Nested GitLab groups work in the URL.

An alias grants access to all operations the configured identity can perform
through these tools. Use `--read-only` to disable writes on every target.
For HTTP use [repository and client grants](http.md) instead. An HTTP tool
call cannot select another repository.

## `gitforge-mcp http`

Serves MCP over HTTP, for clients that can't start a program on this
machine. [Serving over HTTP](http.md) explains the setup. With no options it
serves what `[http]` in the config file sets up.

| Option | Meaning |
|---|---|
| `--repo <url>` | Serve this repository at `/mcp`, on this machine only, to clients with the token in `GITFORGE_MCP_HTTP_TOKEN`. The config file's `[http]` section isn't used. |
| `--allow <grants>` | With `--repo`: [what clients may do](http.md#what-a-client-can-do) beyond reading, separated by commas. |
| `--listen <address>` | The address and port. Defaults to the config file's, then `127.0.0.1:8750`. |

`--read-only` overrides every grant. `--dir` and `--remote` are refused:
there is no checkout. Logs go to stderr and name the client that asked for
each change.

`gitforge-mcp http token` makes a client token. It prints the token to
stdout and the hash for the config file to stderr, and stores neither.

## `gitforge-mcp init`

Run the guided setup from a checkout. Choose Claude Code, Codex, both, or a connection check only. [Getting started](getting-started.md) also covers manual client setup.

```sh
gitforge-mcp init
```

It detects the checkout and forge, reports the credential source without printing the credential, and checks repository access with a fresh, read-only request. It does not use or update cached probes. If no credential is found, it explains API authentication and can offer to store a hidden-input token in the OS keyring before retesting. SSH Git access alone does not authenticate API requests.

The client menu writes user-level `gitforge` entries in Claude Code's `~/.claude.json` and Codex's `~/.codex/config.toml`. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` override these locations. The executable path and arguments are shown before a separate confirmation for each file; the default answer is no. Tokens are never placed in client configuration. Existing server environment, enablement, other servers and unrelated settings are preserved. Existing command/arguments are replaced by the preview; an entry using another transport must be handled manually. Codex comments are retained; Claude JSON formatting may change.

Existing changed files get a private backup beside them before atomic replacement. The backup path is printed. A configuration file edited after the preview is refused; rerun setup to review the new state. Stop clients while changing configuration to avoid concurrent edits. Unchanged entries are not rewritten.

Setup uses the stable invoked executable path when possible, including Homebrew's prefix symlink. It does not pin `--dir` into user-level configuration: each opened checkout supplies the repository. Explicit `--config`, `--remote` and `--read-only` settings are included in the proposed arguments. Desktop clients may have different credentials or environment variables; restart the client and ask it to call `forge_context` to verify its own session.

| Option | Meaning |
|---|---|
| `--client claude` | Configure Claude Code without the client menu. |
| `--client codex` | Configure Codex without the client menu. |
| `--client both` | Configure both, confirming each file separately. |
| `--client none` | Check the connection without client configuration. |
| `--dry-run` | Preview without changing client files or keyring; defaults to both clients. |

```sh
gitforge-mcp init --dry-run --client both
```

Without `--dry-run`, setup requires an interactive terminal and refuses redirected input. Exit 0 means fresh repository access was verified, including anonymous access to public repositories; it does not claim writes are permitted or that every selected client was changed. Unbound, unreachable, timed-out or failed checks exit 1. A declined configuration is explicitly reported as skipped.

## `gitforge-mcp config`

Shows the checkout, host settings and credential sources, including where each value came from: an option, an environment
variable, the config file, the git remote or a default. Run it inside the
repository:

```text
Settings
  config       /home/dev/.config/gitforge-mcp/config.toml  (default)
  dir          .  (default)
  remote       origin  (default)
  read-only    off  (default)
  log          warn  (default)
  cache        /home/dev/.cache/gitforge-mcp/probes.json  (default)
  history      /home/dev/.cache/gitforge-mcp/history  (default)

Repository
  acme/widgets on git.example.com, through remote origin (https://git.example.com/acme/widgets.git)
  checkout     /home/dev/src/widgets

Forge git.example.com (the repository's)
  kind         forgejo  (config file)
  web address  https://git.example.com/  (git remote)
  token from   GITFORGE_TOKEN_GIT_EXAMPLE_COM (not set)  (default)
  credentials  env, keyring, git-credential  (default)

CI ci.example.com
  kind         woodpecker  (config file)
  web address  https://<host>/, or what its links show  (default)
  token from   GITFORGE_TOKEN_CI_EXAMPLE_COM (set)  (default)
  credentials  env, keyring  (default)
```

It reads the config file and the git remote and nothing else: no
credential, and no request to the forge. For a token variable it says
whether it is set, never what it holds. `--json` prints the same as JSON.

It exits 1 if the config file isn't valid (the server would ignore it) or
there's no repository to bind to, and lists the problem under `Problems`.

## `gitforge-mcp context`

Prints what [`forge_context`](../tools/forge-context.md) reports, as JSON:

```bash
gitforge-mcp context
```

It exits non-zero unless the status is `live` or `cached`.

## `gitforge-mcp call`

Runs any offered tool with JSON arguments and prints its result:

```bash
gitforge-mcp call ci_status '{"branch": "main"}'
```

```bash
gitforge-mcp call ci_logs '{"run": 42, "grep": "error"}'
```

The MCP tools work on the repository the agent was started in. To act on
another checkout from the same session, run the command with `--dir`:

```bash
gitforge-mcp --dir ../other-repo call pull_request '{"action": "get", "number": 9}'
```

## `gitforge-mcp wait`

Does what [`ci_wait`](../tools/ci-wait.md) does, for running in the
background:

```bash
gitforge-mcp wait --branch main
```

Choose the commit with one of `--sha`, `--branch` or `--run` (a run number
or its web address; default: the checkout's `HEAD`), and give up after `--timeout` seconds (default and
maximum 1800). Add `--no-fail-fast` to keep waiting after a job fails, and
`--jobs all` to list every job in the result. Each time CI moves on it
prints a progress line to stderr, such as:

```text
[  93s] 15 of 50 jobs finished (11 success, 4 skipped); running: unit tests (step 3 of 4: Run unit tests); waiting: deploy and 3 more
```

Watch stderr for `FAILED STEP` while a job is still running and `FAILED`
when a job fails. A step warning alone does not stop the wait. The forge
must report individual step results for this warning to appear.

When it ends it prints the `ci_wait` result as JSON on stdout.

## `gitforge-mcp ui`

Shows CI runs and workflow files as interactive dependency graphs, with how
long a run took or will likely take, on a page served to this machine only. It prints a link that works once, and runs until
stopped. See [The CI graph](ui.md).

```bash
gitforge-mcp ui
```

`--port` chooses the port; without it, any free one is used.

## `gitforge-mcp auth`

Manages the token kept in the OS keyring. See [Credentials](credentials.md).

| Command | What it does |
|---|---|
| `auth set <host>` | Stores a token for the host. Prompts without echoing, or reads it from stdin. |
| `auth remove <host>` | Removes the stored token. |
| `auth status` | Shows each credential source the repository's host would try, and which one answers. |

## `gitforge-mcp secret`

Available in 0.2.3. A repository admin can set an Actions secret from a pipe or redirected file. The command refuses interactive input.

```sh
gitforge-mcp secret set SIGNING_CERT --base64 < /secure/cert.p12
```

Use `--replace` to overwrite an existing secret. Without `--base64` the input
must be UTF-8. For binary files, use `--base64` and decode the result in your
workflow. The final value must contain 1 to 49,152 bytes.

The stdin command does not require a source grant. To let an MCP client
upload a secret or read a variable from a file or the environment, [authorize the exact source and
destination](../tools/actions-config.md#authorize-a-source) first. Keep secret
values out of tool arguments. Public variables can use inline `value` without a grant.

## Exit codes

| Code | `wait` | Every other command |
|---|---|---|
| 0 | CI passed | it worked |
| 1 | CI failed, or nothing ran | it didn't: the message says why |
| 2 | CI hadn't finished in time, or no run appeared | |
| 3 | it couldn't check | |
| 64 | the command line was wrong, such as `--sha` with `--branch` | the command line was wrong |

A bad command line exits 64 rather than clap's usual 2, so a background
reader of `wait` never mistakes it for "not finished" and runs it again.
`--help` and `--version` exit 0.
