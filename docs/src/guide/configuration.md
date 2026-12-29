# Configuration

Most setups need none; a config file covers hosts the server can't work out on its own, and a few options cover the process.

The server learns almost everything from the repository it's started in: the
forge from the git remote, the forge's kind and version by asking it, and
your credential from the places in [Credentials](credentials.md). Host settings live in one file. The server process can also receive option overrides and [Actions source grants](#actions-source-grants) through its environment.

To see what the server would use, and where each value came from, run
[`gitforge-mcp config`](command-line.md#gitforge-mcp-config) inside the
repository.

## The config file

`~/.config/gitforge-mcp/config.toml` (or under `$XDG_CONFIG_HOME`). On
Windows it's `%APPDATA%\gitforge-mcp\config.toml`. `--config <file>` or
`GITFORGE_MCP_CONFIG` points at another. A missing file is the same as an
empty one. A key the server doesn't know is an error, so a typo is never
silently ignored: the server then ignores the whole file and says so in
`forge_context`, and `gitforge-mcp config` exits 1.

### Forge hosts

```toml
[hosts."git.example.com"]
kind = "gitea"
base_url = "https://git.example.com"
token_env = "MY_FORGE_TOKEN"
credentials = ["env", "keyring", "git-credential"]
```

| Key | Meaning | Default |
|---|---|---|
| `kind` | `gitea`, `forgejo`, `github` or `gitlab`. Skips detection. Required for GitHub Enterprise Server and a self-managed GitLab, which can't be told apart by asking. | asked when the server starts |
| `base_url` | The forge's web address, when the git remote doesn't give it: an SSH remote whose web server isn't `https://<host>`, one on another port, or a forge served under a path. | from the remote |
| `token_env` | Read the token from this variable instead. | `GITFORGE_TOKEN_<HOST>` |
| `credentials` | Which sources to try, in order: `env`, `keyring`, `gh` (GitHub hosts only), `git-credential`. | `env`, `keyring`, `git-credential`; GitHub hosts add `gh` before `git-credential` |

A repository on Gitea, Forgejo or GitHub is `<owner>/<repo>`. In an HTTP
remote, anything before those two parts is the path the forge is served
under. In an SSH remote it's refused, unless `base_url` ends in the same
path: dropping it could name another repository.

A project on GitLab can be in groups inside groups, so its whole path is its
name. If GitLab is served under a path, include that path in `base_url`.

### CI hosts

A CI system outside the forge, such as [Woodpecker](../ci/woodpecker.md) or
[Jenkins](../ci/jenkins.md). Only needed when the repository's commit
statuses don't link to it, or to say where its token is.

```toml
[ci."ci.example.com"]
kind = "woodpecker"
base_url = "https://ci.example.com"
token_env = "MY_WOODPECKER_TOKEN"
credentials = ["env", "keyring"]

[ci."jenkins.example.com"]
kind = "jenkins"
username = "dev"
```

| Key | Meaning | Default |
|---|---|---|
| `kind` | `woodpecker` or `jenkins`. | asked, from the links in commit statuses |
| `base_url` | Its web address, when its status links don't give it, or it isn't `https://<host>/`. | from its links |
| `token_env` | Read the token from this variable instead. | `GITFORGE_TOKEN_<HOST>` |
| `username` | Jenkins only: the user the API token belongs to, when the token isn't stored as `user:token`. | none |
| `credentials` | Which sources to try, in order. | `env`, `keyring`: git's credential helper holds forge passwords, not CI tokens |

### The HTTP server

What [`gitforge-mcp http`](http.md) serves, and to whom. Nothing else uses
this section. Unlike the rest of the file, a mistake here stops the server.

```toml
[http]
listen = "127.0.0.1:8750"
url = "https://gitforge.example.com"
origins = ["https://app.example.com"]

[http.repositories]
widgets = "https://git.example.com/acme/widgets"

[http.clients.phone]
token_sha256 = "<printed by gitforge-mcp http token>"
repositories.widgets = ["ci"]
```

| Key | Meaning | Default |
|---|---|---|
| `listen` | The address and port to listen on. One other machines can reach needs `url`. | `127.0.0.1:8750` |
| `url` | The `https://` address clients use, of the proxy or tunnel in front. | none: this machine only |
| `origins` | Web origins allowed besides `url`'s own. Only for clients that run in a browser. | none |
| `repositories.<name>` | A repository's URL. It's served at `/mcp/<name>`. | |
| `clients.<name>.token_sha256` | The hash of the client's token, from `gitforge-mcp http token`. | |
| `clients.<name>.repositories.<name>` | A repository the client may use, and its [grants](http.md#what-a-client-can-do): `ci`, `pull-requests`, `settings`, `actions-config`, `runners`. `[]` only reads. | |

## Options

These apply to one run of the server, so they're command-line options. Each
has an environment variable too, for clients that can set a server's
environment more easily than its arguments.

| Option | Variable | Default |
|---|---|---|
| `--dir <path>` | `GITFORGE_MCP_DIR` | the current directory |
| `--remote <name>` | `GITFORGE_MCP_REMOTE` | `origin`, or the only remote |
| `--config <file>` | `GITFORGE_MCP_CONFIG` | see above |
| `--read-only` | `GITFORGE_MCP_READ_ONLY` | off: writes are offered where the token allows them |
| | `GITFORGE_MCP_LOG` | `warn`; for `http`, `warn,gitforge_mcp=info`, which adds who asked for each change. Logs go to stderr; stdout carries MCP. |
| | `GITFORGE_MCP_HTTP_TOKEN` | The client token for [`http --repo`](command-line.md#gitforge-mcp-http), at least 32 characters. |
| | `GITFORGE_MCP_CACHE` | the probe cache file, `probes.json` in the user cache directory. Run history is kept in `history/` beside it. |

A command-line option wins over its variable.

## Read-only mode

Start the server with `--read-only` (or `GITFORGE_MCP_READ_ONLY=true`) and it
offers nothing that changes the forge, whatever the token allows:
`ci_control` disappears. `pull_request` and `repo_settings` offer only read actions. `actions_config` offers only `list`, which can still return variable values.
See [Safety and permissions](safety.md).

## Actions source grants

`GITFORGE_MCP_ACTIONS_SOURCES` is an optional JSON array in the server
environment. It authorizes individual file or environment sources for
specific repositories and Actions entries. Without it MCP can set only public variables using inline `value`. See [source grants](../tools/actions-config.md#authorize-a-source).
