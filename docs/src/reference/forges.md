# What works on which forge

Compare supported actions, minimum versions and permission requirements across Gitea, Forgejo, GitHub and GitLab.

The local contract suite checks version gates against Gitea and Forgejo API descriptions. GitHub uses mock responses in CI and optional live contract tests. GitLab uses mock responses only.

| Capability | Gitea | Forgejo | GitHub | GitLab |
|---|---|---|---|---|
| CI runs: list and read | 1.25 | 12 | ✓ | 17 (pipelines) |
| CI jobs per run | 1.25 | 16 | ✓ (each job's latest attempt) | 17 (with child pipelines' jobs) |
| Job logs | 1.25 | 16 (with ranged reads for a cheap tail) | ✓ (once the job has finished) | 17 |
| Cancel a run | 28 | 16 | ✓ | not yet |
| Rerun a run, or its failed jobs | 1.26 | 17 (failed jobs one at a time) | ✓ | not yet |
| Dispatch a workflow | 1.24 | 9 | ✓ (names the run it started on github.com and Enterprise Server 3.21+) | not yet |
| Runner availability (repo admin) | 1.24 | 15 | ✓ (self-hosted runners; GitHub-hosted ones aren't listed) | 17 (Maintainer; every runner the project can use) |
| Job timings for estimates | 1.25 | 9 (approximate before 17) | ✓ | 17 |
| CI outside the forge, from commit statuses | ✓ | ✓ | ✓ (and check runs) | counted in the pipeline it was posted to |
| Pull requests | ✓ | ✓ | ✓ | read: 17 |
| Merge once checks pass | ✓ | ✓ | ✓ (if the repository allows auto-merge) | not yet |
| [Repository Actions secrets and variables](../tools/actions-config.md) (repo admin, Actions enabled) | ✓ | ✓ | ✓ (sealed secrets) | not yet |
| Repository settings, branch protection, webhooks (repo admin) | ✓ | ✓ | ✓ (classic branch protection) | not yet |
| Webhook delivery history | — | — | ✓ | not yet |

For Woodpecker, everything above that it has (jobs with steps, logs,
cancel, rerun of a whole pipeline, dispatch, agents) needs 3.0 or later; the
contract tests run 3.20 beside Forgejo 17 and check every endpoint used
against Woodpecker's own API description.

For Jenkins, everything uses endpoints in core since 1.x (`api/json`,
`consoleText`, `whoAmI`, `computer`, `queue`, `crumbIssuer`, a build's
`stop`, a job's `build` and `buildWithParameters`) and, for stages,
Pipeline: Stage View's `wfapi`. The contract tests run Jenkins 2.580.2 LTS
beside Forgejo 17, with no plugins, and check every write against
Jenkins's own account of it afterwards.

On GitHub, ✓ means github.com and GitHub Enterprise Server 3.14 or later,
the oldest release whose published API description has everything the
driver uses. Enterprise Server needs `kind = "github"` in the
[configuration](../guide/configuration.md).

GitHub differs from Gitea and Forgejo in a few ways an agent may notice:

- **A run is named by its id**, the number in its URL. GitHub's own run
  number counts per workflow, so it repeats; `run=` takes the id.
- **A rerun is the same run, on its next attempt.** `ci_status` shows the
  attempt, and each job's latest attempt: a job that failed and passed on a
  rerun counts as passed.
- **A run from a first-time contributor's fork waits for approval.** That
  reads as pending (blocked), not failed.
- **CI outside Actions** reports through check runs as well as commit
  statuses; each app is one run. Actions' own check runs are its jobs and
  aren't counted twice.
- **Merging once checks pass** uses GitHub's auto-merge, which waits for
  what branch protection and rulesets require. GitHub can't delete the
  branch afterwards unless the repository's *Automatically delete head
  branches* setting is on, so `merge_when_ready` refuses `delete_branch`
  otherwise. Merge styles are `merge`, `squash` and `rebase`.
- **Rate limits** are reported with the time they lift.

## GitLab

GitLab can be read, not yet changed. gitlab.com works as it is, and
GitLab 17.0 or later with `kind = "gitlab"` in the
[configuration](../guide/configuration.md). A project in nested groups is
named by its whole path (`acme/platform/widgets`).

Pull requests here are merge requests, numbered by the number in their URL
(`!7`), and CI runs are pipelines:

- **A run is named by the pipeline's id**, the number in its URL. GitLab has
  one CI configuration, so every run's workflow is `.gitlab-ci.yml`, and its
  event is the pipeline's source (`push`, `merge_request_event`,
  `schedule`).
- **A merge request's own pipelines are found wherever they ran**: on the
  merged result rather than the head commit, or in the fork it comes from.
  Only its newest one counts, as on the merge request's page.
- **Pipelines that aren't the project's CI are left out**, as GitLab leaves
  them out of a commit's status: AI agents' sessions, on-demand scans and
  the web IDE.
- **Jobs that are allowed to fail, and manual jobs nobody has to start,
  don't decide the verdict.** They are marked `optional`, and the summary
  names them apart from the rest. A manual job the pipeline waits for keeps
  it pending.
- **Child pipelines' jobs are listed with the parent's**, as `trigger job /
  job`. A child that fails is a failure, even where the trigger job doesn't
  say `strategy: depend` and GitLab shows the parent as passed. A pipeline
  triggered in another project counts only as its trigger job does.
- **CI outside GitLab** that posts commit statuses counts in the pipeline
  they are posted to. A pipeline that failed because of one shows a failed
  job, `(failed outside the listed jobs)`.
- **Reviews** are put together from approvals, reviewers' requests for
  changes, and threads that can be resolved. Plain comments aren't listed.
- **Job logs have no steps**, so progress names the running jobs only.
