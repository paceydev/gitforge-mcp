# actions_config

List, set and delete repository Actions secrets and variables without passing secret values through the model.

Available since 0.2.3 for repository admins with Actions enabled. See [credentials](../guide/credentials.md) for token permissions.

| `action` | Behavior |
|---|---|
| `list` *(default)* | List names and timestamps; variables include plaintext values |
| `set` | Create an entry, or replace it with explicit consent |
| `delete` | Delete the named entry; requires `confirm_delete=true` |

`kind` is `secrets` (default) or `variables`. For `set` and `delete`, supply a
`name` of up to 255 ASCII letters, digits or underscores. A name cannot start
with a digit or with `GITHUB_`, `GITEA_` or `FORGEJO_`, regardless of case.
For `set`, supply exactly one of `value`, `file` or `env`. Only public variables
accept an inline string. Anyone with repository access can read it. Never put
a secret in a variable or a tool argument.

```json
{"action":"set","kind":"variables","name":"SITE_DEPLOY","value":"on"}
```

To change an existing variable, include `"replace":true`. No grant is needed
for inline text. For either kind, use an authorized `file` (a path on the
server) or `env` (a server environment variable name) for longer inputs.
Secrets require one of these sources over MCP. `base64` encodes the source bytes before upload, useful for
binary signing certificates and preserving line endings. Otherwise sources
must be UTF-8; Forgejo/Gitea may normalize line endings to LF.

`replace` must be true to overwrite an existing entry. The existence check
and write are separate API calls; forges provide no atomic create-only
operation, so concurrent writers can race. Writes cannot restore old secret
values; there is no revert. After an uncertain write, list names before retrying.

```json
{"action":"set","name":"SIGNING_CERT","file":"/secure/cert.p12","base64":true}
```

Read-only mode offers only `list`. Archived repositories reject writes. GitHub secrets are encrypted
with the repository public key using a libsodium-compatible sealed box.
Secret listings contain names and available timestamps. Write responses include the kind, name, operation and `reversible: false`. Variables are public configuration, so their
values are readable. Never store credentials as variables.

For humans, stdin avoids command arguments and shell history:

```sh
gitforge-mcp secret set SIGNING_CERT --base64 < /secure/cert.p12
gitforge-mcp secret set SIGNING_CERT --base64 --replace < /secure/cert.p12
```

## Authorize a source

To use `file` or `env`, the operator sets `GITFORGE_MCP_ACTIONS_SOURCES`
in the server process and restarts it. Supply a JSON array of grants. Each
grant binds one source to an exact checkout URL (HTTPS, without `.git`),
entry kind, name and encoding. The checkout URL uses the forge web root
and owner/repository, including any port and path prefix.

```json
[
  {"repo":"https://example.com/acme/widgets","kind":"secrets","name":"SIGNING_CERT","file":"/secure/cert.p12","base64":true},
  {"repo":"https://example.com/acme/widgets","kind":"variables","name":"REGION","env":"PUBLIC_REGION"}
]
```

Use absolute paths to regular files in operator-controlled directories,
outside checkouts. Keep the source and its parent directories protected
from modification. File symlinks are refused. Only grant a variable access
to data you intend to publish. Do not grant access to forge credentials.
The server rejects empty input and values over 48 KiB after encoding.
The stdin command is independent of these grants. Use a pipe or redirected
file. Both interfaces require HTTPS except for local loopback tests.

## Deletion protection

Set `confirm_delete` to `true` to acknowledge that deletion is irreversible. Missing or false confirmation is refused before any forge request.
This applies to both secrets and variables on every forge. The flag is rejected
on other actions. Use it only when the user explicitly requests deletion; it is
an acknowledgement in the tool call, not a separate interactive approval prompt.
Previous secret values cannot be recovered.

```json
{"action":"delete","name":"SIGNING_CERT","confirm_delete":true}
```
