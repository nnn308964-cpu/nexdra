# Nexdra Universal Bootstrap entry for Windows (PowerShell 5.1 or 7). UNVERIFIED: written without being able to run
# PowerShell or Windows in the build environment (see docs/FEATURES.md). It verifies the Bootstrap's own files first.
param([Parameter(ValueFromRemainingArguments = $true)][string[]]$NxArgs)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
$NxDir = Split-Path -Parent $MyInvocation.MyCommand.Definition
$Boot = Join-Path $NxDir 'bootstrap\powershell\nexdra-bootstrap.ps1'
$List = Join-Path $NxDir 'manifests\files.sha256'
if (-not (Test-Path -LiteralPath $Boot)) { [Console]::Error.WriteLine('Nexdra: bootstrap\powershell\nexdra-bootstrap.ps1 is missing; the package is incomplete. [BOOT-004]'); exit 68 }
if (Test-Path -LiteralPath $List) {
    foreach ($line in Get-Content -LiteralPath $List) {
        if ($line -match '^\s*(#.*)?$') { continue }
        if ($line -notmatch '^([0-9a-f]{64})(?:  | [*])(.+)$') { [Console]::Error.WriteLine('Nexdra: malformed line in files.sha256 [BOOT-005]'); exit 69 }
        if ($Matches[2] -notlike 'bootstrap/*') { continue }
        $want = $Matches[1]; $rel = $Matches[2]
        if ($rel -match '\.\.' -or $rel.StartsWith('/')) { [Console]::Error.WriteLine('Nexdra: unsafe path in files.sha256 [BOOT-005]'); exit 69 }
        $p = Join-Path $NxDir ($rel -replace '/', '\')
        $got = if (Test-Path -LiteralPath $p) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant() } else { '' }
        if ($got -ne $want) { [Console]::Error.WriteLine("Nexdra: $rel is missing or does not match manifests/files.sha256. Nothing was run. [BOOT-005]"); exit 69 }
    }
}
. $Boot
exit (Invoke-NexdraBootstrap -Root $NxDir -Arguments $NxArgs)
