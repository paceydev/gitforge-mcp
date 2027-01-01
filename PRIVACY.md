# gitforge-mcp privacy policy

Updated 1 January 2027. This policy covers gitforge-mcp, including the
Windows package distributed through WinGet (version 0.2.5 and later).
Some features depend on your version and configuration.

gitforge-mcp runs on the machine where you start it. It does not send
usage analytics or crash reports to the project maintainers. The maintainers
do not receive a copy of your repository data through the application.

## What the application reads and sends

To identify the repository and check access, gitforge-mcp reads local Git
settings or a repository URL you supply. It contacts the configured code
hosting and CI services to check their capabilities, identify your account
and permissions, and perform requested operations. Each service receives
requests including the repository or job identifiers, any credentials used
for that service and the connection's source IP address.

Depending on the operation, gitforge-mcp processes account names, branches,
commits, pull requests, workflow files, CI logs, runner details and repository
settings. Writes send the requested content to the selected service. For
example, pull request text may become public, and a configured webhook can
cause the hosting service to send event data to another destination.

Results go to the calling terminal, MCP client or local web interface.
Logs and other results can contain personal information or sensitive text.
An MCP client may forward results to a model provider or save them in chat
history. Check the client's settings and the policies of each service before
connecting a private repository. Read-only mode prevents repository changes
but still permits data retrieval.

## Secret and variable uploads

Running `gitforge-mcp secret set NAME --base64 < secret-file` reads the file
through standard input, encodes its contents and uploads the result as an
Actions secret to the selected repository. Base64 is reversible and provides
no confidentiality. Use HTTPS. For GitHub, gitforge-mcp also seals the secret
with the repository public key before sending it.

Through MCP, a secret upload reads a file or environment variable on the
server only with a matching source grant. The tool returns secret names
and metadata without their values. Repository variables are readable in
plain text and may appear in tool results. Keep credentials out of variables.

## Storage, retention and removal

- Authentication can use environment variables, the operating system
  keyring, the GitHub CLI or a Git credential helper. Tokens saved by
  gitforge-mcp go in the keyring. Use `gitforge-mcp auth remove <host>`
  to remove a saved token. Revoke it with the issuing service to invalidate it.
- The local probe cache stores repository identifiers, service type and
  version, login and permissions so tools remain available during outages.
  It excludes credentials. To estimate CI duration, local history keeps
  workflow and branch names, run identifiers, job information, results
  and timings for up to 150 runs per series and 30 series per repository.
  Older entries are replaced as history fills. There is no fixed deletion date.
- Run `gitforge-mcp config` to locate the cache. Stop the application and
  remove the cache file (normally `probes.json`) and its adjacent `history/`
  directory to clear these records. They can be recreated on the next run.
  If you used setup, remove unwanted client settings and backup files separately.
- Local cleanup does not delete remote data. Delete uploaded secrets and
  variables through the repository settings or the Actions configuration tool.
  For other records, including service logs and client conversations, use the
  relevant provider's controls or contact the server administrator. Their
  retention policies apply.

## Contact

For general privacy questions, open an issue in the project repository.
Issues are public. Omit personal data, private URLs, logs and credentials.
For a suspected data exposure, use the [private reporting channel](SECURITY.md).
