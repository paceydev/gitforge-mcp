# Credentials

Where the server finds a token for your forge, and which scopes to give it.

The server needs to call your forge's API as you. It tries these sources in
order and uses the first that has something:

1. **An environment variable** named after the host:
   `GITFORGE_TOKEN_GIT_EXAMPLE_COM` for `git.example.com`, or for
   `localhost:3000` `GITFORGE_TOKEN_LOCALHOST_3000`. For github.com it
   also reads `GH_TOKEN` and `GITHUB_TOKEN`, and for GitHub Enterprise
   Server `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN`, as the GitHub
   CLI does. For gitlab.com it also reads `GITLAB_TOKEN`; for a self-managed
   GitLab it doesn't, since that token may be another server's.
2. **The OS keyring**: macOS Keychain, Windows Credential Manager, or the
   Secret Service on Linux. Store a token there with:

   ```bash
   gitforge-mcp auth set git.example.com
   ```

   It prompts without echoing, or reads the token from stdin. Remove it
   with `gitforge-mcp auth remove git.example.com`.
3. **The GitHub CLI**, for GitHub hosts only: `gh auth token`, if you've
   signed in with `gh auth login`.
4. **git's credential helper**: whatever already lets you `git push` to that
   host over HTTPS. If you can push, this often needs no setup at all. The
   server asks non-interactively, so it never pops up a login window. On
   GitHub and GitLab what the helper holds has to be a token, and it's used as
   one.

To see which source a repository would use, run this inside it:

```bash
gitforge-mcp auth status
```

## Creating a token (Gitea and Forgejo)

In the forge's web UI, open **Settings → Applications → Generate New Token**.
Choose scopes from this table:

| Scope | Needed for |
|---|---|
| `read:repository` | reading the repository, CI runs and logs, and pull requests |
| `read:issue` | reading PR conversation comments via the issue API |
| `write:issue` | posting PR conversation comments |
| `read:user` | showing who you're signed in as, and runners registered to your own account and your other repositories' jobs |
| `read:organization` | runners registered to an organisation that owns the repository, and its repositories' jobs |
| `read:admin` | runners registered to the whole instance, and every repository's jobs (site administrators only) |
| `write:repository` | opening and merging pull requests; cancelling, rerunning and dispatching CI; changing repository settings, branch protection, webhooks, Actions secrets and variables |

Start with `read:repository` for routine CI reads. The extra read scopes let `ci_runners` see runners registered outside the repository.
They also let it see the other repositories' jobs on those runners, so it
can say whose jobs are holding them.

Repository settings, webhooks, runner listing and Actions configuration also require an
**admin of the repository**. That's a role on the forge, not a token scope.

## Creating a token (GitHub)

The server can reuse a GitHub CLI login. The credential still needs permission for each operation. To manage permissions explicitly, create a
fine-grained personal access token (**Settings → Developer settings →
Personal access tokens**) for the repositories you want, with these
repository permissions:

| Permission | Needed for |
|---|---|
| *Metadata*: read | everything: GitHub grants it with any other |
| *Actions*: read | CI runs, jobs and logs |
| *Checks*: read | CI outside Actions that reports through check runs |
| *Commit statuses*: read | CI outside Actions that reports through commit statuses |
| *Pull requests*: read | listing and reading pull requests and their reviews |
| *Contents*: write | merging pull requests, and deleting the branch afterwards |
| *Pull requests*: write | opening pull requests, posting conversation comments and merging once checks pass |
| *Actions*: write | cancelling, rerunning and dispatching CI |
| *Secrets*: read or write | listing repository secret names, or setting and deleting secrets |
| *Variables*: read or write | listing repository variables and their values, or setting and deleting variables |
| *Administration*: read | the repository's runners and settings, and its branch protection (with an admin role) |
| *Administration*: write | changing the repository's settings and branch protection |
| *Webhooks*: read, or write | listing webhooks and their deliveries, or changing and testing them |

For [Actions configuration](../tools/actions-config.md), gitforge-mcp also
requires repository admin access. Grant write permission for the specific
kind you intend to change. An Actions workflow permission alone does not grant
access to the secrets or variables API.

An organisation's runners need an organisation admin, with the
organisation permission *Self-hosted runners*: read. A classic token with
`repo` (and `workflow` to dispatch, `admin:repo_hook` for webhooks) works
too.

## Creating a token (GitLab)

Create a personal access token (**Edit profile → Access → Personal access
tokens**), or a project access token under the project's settings, with the
scope `read_api`, or `api` to change anything.

What the token can do also depends on your role in the project:

| Role | Needed for |
|---|---|
| *Reporter* | CI and merge requests of a private project |
| *Developer* | opening merge requests, and cancelling, retrying and starting pipelines. Merging too, unless the target branch is protected against it |
| *Maintainer* | the project's runners and the jobs waiting for them, and its settings, protected branches and webhooks |

A public project's CI and merge requests can be read without a token,
except for reviews.
