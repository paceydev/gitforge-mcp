# The CI graph

See a CI run, or a workflow file, as a graph of its jobs and what each one waits for.

```bash
gitforge-mcp ui
```

It serves a page to your own machine and prints a link. Open the link in a
browser; it works once. The page works until you stop the command with
Ctrl+C. Nothing is installed, and the page needs no internet access of its
own. The only thing kept on disk is the run history that
[estimates](../tools/estimates.md) use, and only once you open a run that
hasn't finished.

It binds to a repository like every other command: the checkout you run it
in, or another with `--dir`. Add `--port 8080` to listen on a port you
choose instead of any free one.

## Choosing what to see

The page starts with the checkout's `HEAD` commit, or look up a branch, a
commit, run number or full run URL at the top. Paste the whole URL when copying from the forge. Its last number may be an internal ID. The side lists:

- **Runs** of that commit, including CI outside the forge.
- **Workflow files** at that commit. Choosing one draws a preview: the jobs
  as declared, before anything runs. The heading says that nothing in it has
  run.
- **Earlier runs** of the same workflow, for the same event and branch.

## Reading the graph

Jobs run from left to right. Each has its state as an icon, a colour and a
word. A line joins a job to one that waits for it, and is green once the
first has passed or red if it failed or was cancelled.

| To | Do this |
|---|---|
| Move | Drag |
| Zoom at the pointer | Scroll, or pinch |
| See everything, or go back to how it opened | **Fit** (`f`), **Reset** (`0`) |
| Fold the jobs that passed into one, and the skipped ones into another | **Group passed and skipped**; choose a group to show its jobs again |
| Find a job | Type in **Find a job** (`/`); Enter goes to the next match |
| See what a job waits for and holds up | Point at it with the mouse: the path stands out and the rest fades. To keep it that way, choose the job, then **Upstream**, **Downstream** or **Both** |
| Read a job's log | Choose the job, then **Show log** (the last 2,000 lines) |
| Move between jobs from the keyboard | Arrow keys along the lines, Enter to choose |

A dependency that others already imply isn't drawn at first: if `deploy`
waits for `test` and `test` waits for `build`, a line from `build` to
`deploy` adds nothing. The page says how many are shown. **All
dependencies** shows the rest as dashed lines, and choosing a job always
shows all of its own.

**Group passed and skipped** leaves what still matters: the jobs that are
running, waiting or failed. Some jobs stay outside their group, so that the
order is still right:

- one that passed after a job that didn't
- a skipped one that waits for a job which itself comes after the skipped
  group
- the one you are looking at

Each group opens on its own, and the switch shows a dash while only one is
folded. Finding a job that is in a group finds the group. The group is kept
in the page's address, so reloading keeps it.

A graph opens whole if its labels aren't too small. If not, it opens on the
jobs that are running, or on the first ones.

A run that is going refreshes every few seconds. Jobs keep their places,
unless you group them: then a job joins its group when it is done, and what
you are looking at stays still. If the forge stops answering, the last graph
stays with a line saying since when.

## How long a run takes

The line under the run's name says:

| The run | What it says |
|---|---|
| Finished | How long it took |
| Going | How long it has gone, and when it will likely finish, with a later time in case it is slow |
| Going for longer than 9 in 10 passing runs | That, and how long those took |
| Going, with too few past runs to compare | How long it has gone, and that there is no estimate |

The estimate is for a run that passes, and is the one `ci_status` gives. See
[Estimates](../tools/estimates.md) for how it is worked out and how far to
trust it. CI outside the forge has none.

## Where dependencies come from

Forges list a run's jobs, but most don't say what each waits for. Whatever
isn't known is said on the page, never guessed.

| CI | Dependencies come from | Previews |
|---|---|---|
| GitHub, Gitea, Forgejo | the workflow file at the run's commit, matched to the run's jobs by name | yes |
| GitLab | GitLab's GraphQL API, for the pipeline's own jobs | no |
| Woodpecker | its API, from 3.19 | no |
| Jenkins, and CI known only from commit statuses | nothing: jobs are drawn without lines | no |

From a workflow file it reads `needs`, matrices with `include` and
`exclude`, and reusable workflows in the same repository. These can't be
known before a run:

- **A matrix computed by another job** is one job with `…` in its name until
  the run lists the real ones.
- **A reusable workflow in another repository** isn't read. Its jobs appear
  once the run lists them, without the order among themselves.
- **A job the run doesn't list** yet, or never did, has a dashed outline.
- **A job that matches nothing in the file, or more than one job**, is drawn
  without lines.

A `pull_request_target` run uses the base branch's workflow file, which may
differ from the one at the run's commit; the page says so.

## Who can open it

The page shows what your credential can read, so it is guarded:

- It listens on `127.0.0.1` only, so other machines can't reach it.
- It needs the session cookie that the printed link gives, once. Other
  accounts on the machine can't open the page without the link.
- It refuses requests addressed to any other host name and requests from
  other websites.
- It is read-only, whatever your credential allows, and answers only reads.
- Tokens stay in the command. The page asks the command, and the command
  asks the forge.

Logs are shown as the forge returns them. If a job printed a secret that the
forge didn't mask, the log has it here too.
