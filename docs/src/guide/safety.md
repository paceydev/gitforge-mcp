# Safety and permissions

What the server will change, what it refuses, and how it keeps your credentials out of sight.

An agent with forge access can merge the wrong commit, merge before CI has
run, or cancel someone else's build. gitforge-mcp is built so that the safe
call is the easy one, and so that a refusal always says why.

## At a glance

| Risk | What stops it |
|---|---|
| A tool that can't work on this forge | It isn't offered. Each tool is gated on the forge's kind and version and your permissions, and a tool missing from the gate table is never offered. |
| An action your access doesn't allow | It isn't in the tool's schema, and a call naming it is refused with the forge's reason. |
| Any change at all, when you don't want one | `--read-only` hides `ci_control` and removes write actions from `pull_request`, `repo_settings` and `actions_config`. Readable variables remain visible. |
| A settings change other than the one reviewed | `repo_settings` `apply` takes the fingerprint `plan` returned and refuses if the section changed since; `revert` requires a post-apply fingerprint and refuses if the section changed after the apply. |
| A webhook secret in the conversation | Secrets are write-only: no forge returns one, and every `repo_settings` reply, errors from the forge included, has any secret from the request scrubbed. |
| An Actions secret in a tool reply | MCP uploads require a [source grant](../tools/actions-config.md#authorize-a-source) tied to the repository, kind, name and encoding. GitHub secrets are sealed with the repository public key. Secret listings omit values. |
| Accidental deletion of an Actions secret or variable | `actions_config` refuses deletion unless `confirm_delete=true`; deletion is irreversible and has no undo. |
| Merging commits nobody reviewed | `merge` and `merge_when_ready` take `expected_head_sha` and refuse if the branch has moved. The forge checks it too. |
| Merging before CI passed | `merge` refuses unless CI on the head commit is `success`. `nothing_ran` (every job skipped) doesn't count. Turning this off takes `require_ci: false`. |
| Scheduling a merge that wouldn't wait | `merge_when_ready` checks the base branch’s required status checks when scheduling and refuses to schedule if there are none. GitLab always waits for the pipeline. |
| A write sent twice | Writes are never retried once their request has gone. A timeout is reported, not repeated. |
| A Jenkins parameter dropped without a word | `dispatch` refuses a parameter the job doesn't define, before sending anything. `rerun` refuses a build with a password or file parameter it can't repeat. |
| A token in a log, an error or a reply | Credentials live in a type that won't print itself, and the tests check tool output for them. |
| A token sent to the wrong host | A token goes only to the host it was given for: a forge token to the forge, a Woodpecker token to that Woodpecker. |
| A client on the [HTTP server](http.md) doing more than you meant | Each has its own token, repositories and grants. Without a grant it only reads CI and pull requests. Other repositories' names are withheld too. |
| A web page calling the HTTP server | Requests need a token, and a `Host` or `Origin` the server doesn't know is refused. |
| A token on a command line | The server finds credentials itself. The agent never sees a token or a command carrying one. |
| Another website, machine or account reading CI through [`gitforge-mcp ui`](ui.md) | The page listens on the loopback address, checks each request's `Host` and origin, and needs a cookie from a link that works once. It is read-only and never gets a token. |
| A token in a remote URL | The URL is shown with its credentials removed. |

## Only what will work is offered

The server probes the forge when it starts: its kind and version, who the
credential belongs to, and what that user may do in the repository. Each
tool and each action is then checked against the [capability
table](../reference/forges.md). What isn't available isn't listed, and
[`forge_context`](../tools/forge-context.md) says why, in words such as
*"cancel needs Forgejo 16 or later; this server runs 15.0.11"*.

Capabilities come from the forge's version, not from calling an endpoint
and reading a 404. Tools are marked for clients: `readOnlyHint` when none of
the actions offered writes, and `destructiveHint` when one does.

## Writes

Every write is gated on a capability, refused in read-only mode, and
covered by contract tests against each forge version in the test matrix.
GitLab isn't in that matrix: its writes are tested against mock responses.

| Write | Needs |
|---|---|
| `pull_request` `create`, `merge` | write access to the repository |
| `pull_request` `merge_when_ready`, `cancel_auto_merge` | write access, and the forge's auto-merge (on GitHub, the repository must allow it) |
| `actions_config` `set`, `delete` | repository admin, Actions enabled and token permission for the entry type. File and environment sources require grants. Inline `value` is public and only allowed for variables. Deletion needs `confirm_delete=true`. |
| `repo_settings` `apply`, `revert`, `test_webhook` | repository admin and permission to change the relevant settings |
| `ci_control` `cancel`, `rerun`, `rerun_failed`, `dispatch` | write access, and a forge version with that API (see [`ci_control`](../tools/ci-control.md)) |

On Jenkins, which doesn't say what a user may do, writes are offered to
any signed-in user, and a refusal names the permission most likely
missing.

Each write request is sent once. If it times out, the reply says so and
the agent can look at what happened (`ci_status`, `pull_request get`)
before deciding what to do next.

## Merging

`merge` refuses when:

- the head isn't `expected_head_sha` any more;
- the pull request conflicts with its base;
- CI on its head commit hasn't passed, unless `require_ci: false`.

A repository with no CI at all (Actions off, or never a run) isn't held to
the CI check, and the reply says so. One case slips through: a pull
request that adds the repository's first workflow, merged before that
workflow has run.

`merge_when_ready` refuses a moved head, a conflict or a closed pull
request in the same way. It can merge immediately if CI on the head has
already passed or the repository has never run CI. Once it schedules a
merge, the forge merges
whatever the head is when the checks pass, so commits pushed in the
meantime are merged too, once their checks pass. GitLab cancels the
schedule instead. On GitHub it refuses
`delete_branch` unless the repository deletes head branches itself,
because GitHub can't do it afterwards.

## Credentials

- Tokens come from an environment variable, the OS keyring, the GitHub CLI
  or git's credential helper, at the moment they're needed. See
  [Credentials](credentials.md).
- The probe cache excludes tokens. If you choose to save a token during setup or with `auth set`, the server uses the OS keyring.
- git's credential helper is asked non-interactively: no prompts, no
  askpass or credential-manager windows.
- `forge_context`, `gitforge-mcp config` and `gitforge-mcp auth status` say
  where a credential came from, never what it is.
- Give a token the narrowest scopes that cover what you need:
  start with `read:repository` for ordinary CI reads on Gitea and Forgejo. Use `--read-only` to disable writes even if your credential permits them.

## Reporting a vulnerability

Please report security issues privately, as `SECURITY.md` in the
repository describes, not in a public issue.
