# Serving over HTTP

`gitforge-mcp http` serves clients that can't start a program on your machine, such as a phone or a chat assistant.

If your agent runs beside your checkout and can start a program, use stdio.
It can pick up your current branch and needs no listener or client token.

## Three ways to use one server

The [example configuration](#for-other-machines) gives each of these clients
a different token. Put the token in the client's connection settings. Keep
it out of prompts and chat history.

### Ask Claude on your phone which job failed

Set this up once on the web with [Claude Pro or Max](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp).
Claude's servers need to reach the HTTPS endpoint.

1. Open **Connectors** and choose **+ Add → Add custom connector**.
2. Enter `https://gitforge.example.com/mcp/widgets`, select **Continue**
   and name the connector **Acme**.
3. Choose **API key**, paste the **phone** token and select
   **Authorization: Bearer**. Claude adds the prefix. Select **Add**.

Open Claude on iOS or Android with the same account, enable Acme in the
chat and ask:

> Which job failed in the latest Acme build?

The connection already identifies `acme/widgets`. Claude can call
`ci_status` with no arguments to check the latest commit on the default
branch. If several workflows ran, it sees them together. If nothing ran on
that commit, it should say so instead of reporting an older failure.

> Show me the first error from that job. What should I check next?

Claude can use the run number from the result with `ci_logs`. The phone
token can't rerun the job. You never have to paste a run URL.

### Check a PR in a shared Claude Team workspace

Have a workspace owner add **Acme PRs** with the same widgets URL and the
**chat** token. Only share this connection with people who may read the
repository and its logs. Members select **Connect** beside **Acme PRs**
in **Connectors**. Then ask in Claude:

> For PR #42, check the latest commit on the PR. Which checks are still
> pending? Link to any failures.

Claude can look up the PR with `pull_request` and check the head SHA with
`ci_status`. It can't merge the PR or restart CI. If someone asks for a
rerun, a maintainer can use the separate release client below.

### Rerun a build in one repository and monitor another

In [Claude Code](#connect-a-client), configure `widgets` and `site` with
the **release** token. Use one server entry per repository.

> Rerun widgets build number 1778. While it runs, check the latest CI
> result on the site repository's main branch.

On a forge that supports reruns, the client can use `ci_control` on widgets
and `ci_status` on site. The `ci` grant also allows starting and cancelling
runs on widgets. Site stays read-only. If the client starts a background
`ci_wait` on widgets, only its widgets connection can poll or cancel that
task. The same token at the site URL can't reach it.

## What a client can do

Every client acts on the forge as **the server's own account**: the
credential the server finds on the machine it runs on. The forge doesn't
know which client asked, so the server decides what each may do, and logs
who asked for each change.

- Each client has its own token, and a list of repositories it may use.
- Each repository has its own address, such as `/mcp/widgets`.
- A client can read CI and pull requests. Anything more is a **grant**, for
  one client in one repository.

| Grant | Lets the client |
|---|---|
| `ci` | cancel, rerun and start CI |
| `pull-requests` | comment on, open and merge pull requests |
| `settings` | read and change repository settings and webhooks |
| `actions-config` | read and change Actions variables, and list and delete secrets |
| `runners` | see runners, their queues and the names of other repositories using them |

A grant never adds anything the server's credential can't do. Reading
settings and variables needs a grant too, because both can hold secrets.

Give the server a credential that reaches only the repositories you serve.
If a token leaks or a client is tricked, that limits the damage.

## On one machine

To try it, or to connect a local client that only speaks HTTP, serve one
repository on the loopback address. Make a token and give it to the server
in `GITFORGE_MCP_HTTP_TOKEN`:

```sh
export GITFORGE_MCP_HTTP_TOKEN="$(gitforge-mcp http token)"
gitforge-mcp http --repo https://git.example.com/acme/widgets
```

It serves `http://127.0.0.1:8750/mcp`. Other machines can't connect. Add
`--allow ci,pull-requests` to grant more than reading, and `--listen` for
another port.

## For other machines

Set up the repositories and clients in the [config
file](configuration.md#the-http-server). Make a token for each client:

```sh
gitforge-mcp http token
```

It prints the token, for the client, and its `token_sha256`, for the config
file. The server never stores the token itself.

```toml
[http]
listen = "127.0.0.1:8750"
url = "https://gitforge.example.com"

[http.repositories]
widgets = "https://git.example.com/acme/widgets"
site = "https://git.example.com/acme/site"

[http.clients.phone]
token_sha256 = "<printed by gitforge-mcp http token>"
repositories.widgets = []

[http.clients.chat]
token_sha256 = "<printed by gitforge-mcp http token>"
repositories.widgets = []

[http.clients.release]
token_sha256 = "<printed by gitforge-mcp http token>"
repositories.widgets = ["ci"]
repositories.site = []
```

An empty list grants basic reads. Omitting a repository hides it entirely.
For example, the phone gets a 404 at `/mcp/site`.

Then run `gitforge-mcp http`. It prints each client's addresses and what it
may do there. A mistake in this section stops it from starting.

The server doesn't encrypt, so put a proxy or tunnel with HTTPS in front of
it. With Caddy:

```text
gitforge.example.com {
    reverse_proxy 127.0.0.1:8750
}
```

The proxy has to pass on the `Host` and `Authorization` headers, and must
not log `Authorization`. If it runs on another machine or in another
container, `listen` can be another address, such as `0.0.0.0:8750`, once
`url` is set. Keep that port closed to everything but the proxy.

## Connect a client

Any client works that speaks MCP over Streamable HTTP and can send a fixed
`Authorization: Bearer <token>` header. There is no OAuth sign-in.

**Claude Code**, with the token in an environment variable:

```json
{
  "mcpServers": {
    "widgets": {
      "type": "http",
      "url": "https://gitforge.example.com/mcp/widgets",
      "headers": { "Authorization": "Bearer ${GITFORGE_RELEASE_TOKEN}" }
    },
    "site": {
      "type": "http",
      "url": "https://gitforge.example.com/mcp/site",
      "headers": { "Authorization": "Bearer ${GITFORGE_RELEASE_TOKEN}" }
    }
  }
}
```

**claude.ai**: add a custom connector with the repository's address, choose
API key authentication and send the token as `Authorization: Bearer`.
Anthropic's servers make the connection, so the address has to be reachable
from the internet.

**A team chat**: give the assistant or bot one token with no grants. Anyone
who can talk to it can use whatever it was granted, whoever they are.

## Remove a client

Delete its section from the config file and restart the server. To replace a
leaked token, put the new one's hash there instead. The config file is read
when the server starts. Restart after changing host or CI settings too.

## What's different from a local server

- `ci_status`, `ci_logs` and `ci_wait` default to the latest commit on the
  default branch. To check something else, give a branch, full 40-character
  SHA or run. This default never selects a run to change.
- `ci_wait` returns after 90 seconds unless given `timeout_seconds`, because
  proxies and clients cut long calls. The client calls it again. Background
  MCP tasks default to 30 minutes. Only the same client at the same repository
  address can poll or cancel a task.
- Actions secrets and variables can't be set from files or environment
  variables on the server.
- The server checks the forge again every five minutes, so a change to the
  account's access, or a forge that was down, needs no restart.
- If a client disconnects, a wait ends but a change is finished. When the
  server stops, it ends waits and gives changes 8 seconds to finish.

## What's refused

| Request | Answer |
|---|---|
| Missing, repeated or invalid bearer credentials | 401 |
| A repository the client wasn't given, or that doesn't exist | 404, the same for both |
| A `Host` other than this machine or the one in `url` | 403 |
| A web page's `Origin` that isn't `url` or in `origins` | 403 |
| A body over 256 KiB | 413 |
