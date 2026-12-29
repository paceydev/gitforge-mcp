# ci_logs

The end of each failed job's log, trimmed and searchable.

## Parameters

| Parameter | Meaning |
|---|---|
| `sha`, `branch`, `run` | Which commit or run, as for [`ci_status`](ci-status.md). Defaults to the checkout's `HEAD` locally or the default branch tip over HTTP. |
| `job` | Only jobs whose name contains this text (case-insensitive). |
| `all` | Include jobs that didn't fail. Default: only failed and cancelled jobs. |
| `tail` | Lines from the end of each log. Default 80; `0` reads the whole log. |
| `grep` | A regular expression: keep only matching lines, before `tail` applies. Case-insensitive. |
| `timestamps` | Keep the runner's timestamp on each line. |

The server selects jobs across all pages and returns logs for up to six matches. If more match, use `job` to narrow the search. By default it removes timestamps and returns the last 80 lines. Even with `tail: 0`, the reply keeps at most 60,000 bytes per job, starting from the end. Forgejo 16 and later support ranged reads for log tails.
