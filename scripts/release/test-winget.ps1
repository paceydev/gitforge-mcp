# Run on a disposable Windows machine. Validation is read-only unless -Install is passed.
param(
    [Parameter(Mandatory = $true)][string]$ManifestDirectory,
    [switch]$Install
)
$ErrorActionPreference = 'Stop'
$PackageId = 'paceydev.gitforge-mcp'
if ($env:OS -ne 'Windows_NT') { throw 'This test requires Windows and WinGet.' }
$ManifestDirectory = (Resolve-Path $ManifestDirectory).Path
$VersionManifest = Join-Path $ManifestDirectory "$PackageId.yaml"
$Match = Select-String -Path $VersionManifest -Pattern '^PackageVersion: "([0-9]+\.[0-9]+\.[0-9]+)"$'
if (-not $Match) { throw 'Cannot read the generated package version.' }
$Version = $Match.Matches[0].Groups[1].Value
winget validate $ManifestDirectory
if ($LASTEXITCODE -ne 0) { throw 'WinGet manifest validation failed.' }
if (-not $Install) { return }
if (Get-Command gitforge-mcp.exe -ErrorAction SilentlyContinue) {
    throw 'An existing gitforge-mcp is on PATH. Use a clean Windows Sandbox for installation testing.'
}
$Installed = $false
$Temporary = Join-Path ([IO.Path]::GetTempPath()) ('gitforge-winget-' + [guid]::NewGuid())
$OriginalPath = $env:Path
try {
    winget install --manifest $ManifestDirectory --scope user --disable-interactivity --accept-package-agreements --accept-source-agreements
    if ($LASTEXITCODE -ne 0) { throw 'WinGet installation failed. Check LocalManifestFiles policy and installer output.' }
    $Installed = $true
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    $Executable = (Get-Command gitforge-mcp.exe -ErrorAction Stop).Source
    # Windows on ARM can run x64 programs, so check the installed PE itself.
    $Native = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    $Machine = @{ X64 = 0x8664; Arm64 = 0xAA64 }[$Native]
    $Reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Executable))
    try {
        $Reader.BaseStream.Position = 0x3C
        $Reader.BaseStream.Position = $Reader.ReadInt32()
        if ($Reader.ReadUInt32() -ne 0x4550 -or $Reader.ReadUInt16() -ne $Machine) {
            throw "Expected a native $Native executable."
        }
    } finally { $Reader.Dispose() }
    Write-Host "Verified native $Native executable."
    $Reported = (& $Executable --version).Trim()
    if ($LASTEXITCODE -ne 0 -or $Reported -ne "gitforge-mcp $Version") { throw "Unexpected installed version: $Reported" }
    if ([version]$Version -ge [version]'0.2.5') {
        $Notices = (& $Executable --licenses) -join "`n"
        if ($LASTEXITCODE -ne 0 -or !$Notices.Contains('Copyright (c) Tokio Contributors') -or !$Notices.Contains('AWS Libcrypto')) {
            throw 'Missing installed third-party notices.'
        }
    }
    $InitHelp = (& $Executable init --help) -join "`n"
    if ($LASTEXITCODE -ne 0 -or $InitHelp -notmatch '--dry-run' -or $InitHelp -notmatch '--client') { throw 'Guided init command is missing.' }
    New-Item -ItemType Directory -Path $Temporary | Out-Null
    $Info = New-Object System.Diagnostics.ProcessStartInfo
    $Info.FileName = $Executable
    $Info.Arguments = '--dir "' + $Temporary + '"'
    $Info.UseShellExecute = $false
    $Info.RedirectStandardInput = $true
    $Info.RedirectStandardOutput = $true
    $Info.RedirectStandardError = $true
    $Info.EnvironmentVariables['GIT_CEILING_DIRECTORIES'] = (Split-Path $Temporary)
    $Process = New-Object System.Diagnostics.Process
    $Process.StartInfo = $Info
    $Started = $false
    try {
        $Started = $Process.Start()
        $OutputTask = $Process.StandardOutput.ReadToEndAsync()
        $ErrorTask = $Process.StandardError.ReadToEndAsync()
        $Process.StandardInput.WriteLine('{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"winget-smoke","version":"1.0"}}}')
        $Process.StandardInput.Close()
        if (-not $Process.WaitForExit(15000)) { $Process.Kill(); throw 'MCP startup timed out.' }
        if ($Process.ExitCode -ne 0) { throw 'MCP process failed.' }
        $Responses = $OutputTask.GetAwaiter().GetResult() -split "`n" | Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json }
        $Response = $Responses | Where-Object { $_.id -eq 1 } | Select-Object -First 1
        if ($Response.error -or $Response.result.serverInfo.name -ne 'gitforge-mcp') { throw 'MCP initialize response was invalid.' }
    } finally {
        if ($Started -and -not $Process.HasExited) { $Process.Kill() }
        $Process.Dispose()
    }
    Write-Host "WinGet install, PATH, version and MCP startup passed for $Version."
} finally {
    try {
        if ($Installed) {
            winget uninstall --manifest $ManifestDirectory --disable-interactivity --accept-source-agreements
            if ($LASTEXITCODE -ne 0) { throw 'WinGet uninstall failed.' }
            if (Get-Command gitforge-mcp.exe -ErrorAction SilentlyContinue) { throw 'Command still on PATH after uninstall.' }
            Write-Host 'Verified uninstall.'
        }
    } finally {
        $env:Path = $OriginalPath
        if (Test-Path $Temporary) { Remove-Item -LiteralPath $Temporary -Recurse -Force }
    }
}
