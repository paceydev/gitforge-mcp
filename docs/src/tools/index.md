# The tools

What each tool answers, when it is offered, and the conventions they share.

Ask your agent about the repository: *"did my push pass?"*, *"why did CI
fail?"*, *"is the runner busy?"*, *"is PR 12 ready to merge?"*. It picks the
tool. You don't need to know the tools to use them; this is for reading
what the agent did, or for calling them yourself with
[`gitforge-mcp call`](../guide/command-line.md#gitforge-mcp-call).

With [additional repositories](../guide/command-line.md#additional-repositories)
configured, every tool accepts a `repository` alias for that call only.

## Tools

| Tool | Answers | Offered when | Changes anything |
|---|---|---|---|
| [`forge_context`](forge-context.md) | Which repository and forge this is, who you are, and why anything is missing | always | no |
| [`ci_status`](ci-status.md) | Did CI pass on this commit, and where has it got to? | CI runs or commit statuses can be read | no |
| [`ci_logs`](ci-logs.md) | Why did it fail? | job logs can be read | no |
| [`ci_runners`](ci-runners.md) | Is a runner free, and what is waiting? | runners can be listed (repository admins) | no |
| [`ci_wait`](ci-wait.md) | Tell me when CI finishes | CI runs or commit statuses can be read | no |
| [`ci_estimate`](ci-estimate.md) | How long will CI take? | CI runs can be read | no |
| [`pull_request`](pull-request.md) | List, read, open and merge pull requests | pull requests can be read | `comment`, `create`, `merge`, `merge_when_ready`, `cancel_auto_merge` |
| [`ci_control`](ci-control.md) | Cancel, rerun or dispatch CI | the forge can do one of them, with write access | always |
| [`actions_config`](actions-config.md) | List and manage Actions secrets and readable variables | repository admin, Actions enabled | `set`, `delete` |
| [`repo_settings`](repo-settings.md) | Show and change merge options, branch protection and webhooks | you are an admin of the repository | `apply`, `revert`, `test_webhook` |

A tool that can't work on this forge, at its version, with your access,
isn't listed at all. [`forge_context`](forge-context.md) says what is
missing and why. With `--read-only`, nothing that changes the forge is
listed. See [Safety and permissions](../guide/safety.md).

## Choosing a commit

With a checkout, CI reads default to `HEAD`. [Over HTTP](../guide/http.md),
`ci_status`, `ci_logs` and `ci_wait` use the latest commit on the repository's
default branch. With stdio and `--repo`, give an explicit target. Choose
one of the following parameters.

| Parameter | Meaning |
|---|---|
| `sha` | A commit sha, full or abbreviated. |
| `branch` | A branch on the forge: its latest commit, which may not be what you have checked out. |
| `run` | A run's `number`, or its whole web address (its `url`). On GitHub, the number is the run id; on GitLab, the pipeline id. Where the forge runs no CI of its own, a Woodpecker pipeline number. |

If `HEAD` has no runs, the reply says why when the forge's copy of the
branch is elsewhere: `HEAD` is behind it, ahead and not pushed, or
diverged.

### Run numbers and addresses

From Gitea 1.26, a run's web address ends in an internal id, not its run
number: run 1778 can be at `.../actions/runs/2127`. Copy the whole address
rather than the number at its end. An address always names the run whose
page it is, on every forge, and an address in another repository is
refused.

A number given as `run` is always a run number:

- If it is only an internal id, the error names the run it belongs to.
- If it is one run's number and another run's id, on a forge whose
  addresses end in the id, `ci_status`, `ci_logs` and `ci_wait` take the
  run with that number and say so in `notes`. `ci_control` does nothing
  and gives both addresses, so that it can't cancel or rerun the wrong run.

Gitea before 1.26 and Forgejo put the run number in the address. On GitHub
and GitLab, the number and the id are the same.

## Choosing what to list

`ci_status` and `ci_wait` list only the jobs that need attention by
default: failed, cancelled or not finished. The rest are counted in
`jobs_omitted` (`"26 success, 24 skipped"`). `jobs: "all"` lists every job,
and `jobs: "none"` gives the verdict, summary and progress only. On a
50-job workflow that passed, the default cuts the reply from about 7,300
characters to about 700.

## Verdicts

`ci_status` and `ci_wait` use these verdicts:

| `verdict` | Meaning |
|---|---|
| `success` | Every job finished, none failed, and at least one actually ran. |
| `failure` | Every job finished, and at least one failed or was cancelled. |
| `failing` | A job has already failed; others are still going. |
| `pending` | Not finished, nothing failed so far. |
| `nothing_ran` | Every job was skipped. Not a pass. |
| `no_runs` | No CI run for this commit (yet). |

## Replies

Every tool replies with JSON. Errors are plain sentences that say what to
do, such as which version a capability needs, or which scope a token is
missing.
