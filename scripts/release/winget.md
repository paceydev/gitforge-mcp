# WinGet packaging

The planned package ID is **`paceydev.gitforge-mcp`**, distributed as portable
ZIPs for Windows x64 and ARM64. WinGet installs the matching executable and
adds a stable `gitforge-mcp.exe` command alias. Git is declared as a dependency.
No Rust toolchain is needed. The package uses the published native Windows
archives; publisher signing can be added to those binaries later.

## Current status

The local validation candidate is **0.2.3**. Both published Windows ZIPs
passed checksum, layout, architecture and release attestation checks.
All three generated manifests passed the WinGet 1.12.0 JSON schemas from
winget-cli revision `d9acda871de78385492753450218694d54cd1078`.
Native x64 and ARM64 installation checks and maintainer review are pending.
No manifest has been submitted. Generated files stay under ignored `target/`.

## Generate after native publication

Download the two Windows ZIPs and SHA256SUMS from the same release:

```sh
gh release download v0.2.3 --repo paceydev/gitforge-mcp --dir target/winget-release-0.2.3 \
  --pattern '*-pc-windows-msvc.zip' --pattern SHA256SUMS
python3 scripts/release/winget.py 0.2.3 target/winget-release-0.2.3
```

The generator requires the GitHub CLI. Before writing the three YAML files,
it verifies both archive hashes, the expected ZIP layout, each executable's
PE architecture and GitHub provenance from `release.yml` at the matching
release tag. It refuses missing assets, inconsistent inputs and overwriting
different manifests. It never downloads, installs, forks or submits anything.

The output folder is:

```text
target/winget/manifests/p/paceydev/gitforge-mcp/0.2.3/
```

Local generator regression checks:

```sh
python3 -m unittest discover -s scripts/release -p 'test_winget.py'
```

## GitHub Actions validation

Run **WinGet validation** manually with a published version such as `0.2.3`
once the workflow is on the default branch. Pushes changing WinGet files
on `feat/winget-package` also validate 0.2.3. Both Windows jobs use the
same verified manifest artifact. Each checks the installed PE architecture
against the native OS and verifies removal of the command after uninstall.
The workflow has read-only repository permissions and never submits a package.

## Native Windows checks

If using the validation ZIP, extract it and run the commands below from
the extracted root. WinGet downloads the published binaries during installation.

Use a clean disposable Windows environment, with WinGet 1.12 or later.
Microsoft also provides a [Windows Sandbox test helper](https://learn.microsoft.com/en-us/windows/package-manager/package/repository#step-2-test-your-manifest-with-windows-sandbox).

Validate the generated manifest set:

```powershell
.\scripts\release\test-winget.ps1 -ManifestDirectory .\target\winget\manifests\p\paceydev\gitforge-mcp\0.2.3
```

Local manifest installation must be enabled in the disposable test environment.
If necessary, run this once in an elevated terminal:

```powershell
winget settings --enable LocalManifestFiles
```

Then run the install test from a regular user terminal:

```powershell
.\scripts\release\test-winget.ps1 -ManifestDirectory .\target\winget\manifests\p\paceydev\gitforge-mcp\0.2.3 -Install
```

With `-Install`, the script refuses a pre-existing gitforge-mcp on PATH,
installs per user, checks the command alias, version and `init --help`, performs
a real MCP initialize exchange, and uninstalls the test package in a cleanup
block. It does not run guided setup or change Claude/Codex configuration. Git may be
installed by WinGet as a dependency and is not removed by this test.
Repeat native validation on both x64 and ARM64. JSON-schema validation on a
Mac is useful but does not replace these installation checks.

## Submit after review

After native checks pass, copy the three files into a fork of
[`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs), under
`manifests/p/paceydev/gitforge-mcp/0.2.3/`. Review the commit message with the
maintainer before pushing or opening the submission pull request. Microsoft
performs its own validation and review; availability in the WinGet catalog
must be confirmed after acceptance.

Only after acceptance, document this public installation command:

```powershell
winget install --id paceydev.gitforge-mcp --exact
```

Submission uses the existing GitHub account. It does not require a Microsoft
Store developer account. Do not start project GitHub CI, create release tags,
or submit the manifest without the maintainer's authorization.
