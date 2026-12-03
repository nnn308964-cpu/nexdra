# Nexdra Bootstrap, PowerShell implementation (Windows). UNVERIFIED (not run). Scope on Windows in this build:
# platform report, distribution manifest + file verification, project discovery, diagnose, and starting the Nexdra command
# line directly, plus the user-level global command (nexdra.cmd in %LOCALAPPDATA%\Nexdra\bin, User PATH only with --add-path;
# also UNVERIFIED). NOT available on Windows: the Bootloader (failed-boot tracking, instances, recovery) and installed mode. Data files are parsed as key=value text, never executed; there is no Invoke-Expression.

function Read-NxKv([string]$Path, [string[]]$Allowed) {
    $r = [ordered]@{}; $multi = @{}
    foreach ($l in Get-Content -LiteralPath $Path) {
        if ($l -eq '' -or $l.StartsWith('#')) { continue }
        $i = $l.IndexOf('=')
        if ($i -le 0) { throw "malformed line: $l" }
        $k = $l.Substring(0, $i); $v = $l.Substring($i + 1)
        if ($Allowed -and ($Allowed -notcontains $k)) { throw "unknown key: $k" }
        if ($k -eq 'require' -or $k -eq 'marker') { if (-not $multi.ContainsKey($k)) { $multi[$k] = @() }; $multi[$k] += $v } else { $r[$k] = $v }
    }
    foreach ($k in $multi.Keys) { $r[$k] = $multi[$k] }
    return $r
}
function Test-NxRelPath([string]$P) { return ($P -and -not $P.StartsWith('/') -and -not $P.Contains('..') -and -not $P.Contains(':') -and -not $P.Contains('\')) }
function Write-NxFail([string]$Code, [string]$Msg) { [Console]::Error.WriteLine("Nexdra: $Msg [$Code]"); return (64 + [int]$Code.Substring(5)) }
function Test-NxFiles([string]$Root) {
    $list = Join-Path $Root 'manifests\files.sha256'
    if (-not (Test-Path -LiteralPath $list)) { return 'manifests/files.sha256 is missing (not verified)' }
    foreach ($line in Get-Content -LiteralPath $list) {
        if ($line -match '^\s*(#.*)?$') { continue }
        if ($line -notmatch '^([0-9a-f]{64})(?:  | [*])(.+)$') { return 'malformed line in files.sha256 (expected: 64 lowercase hex digits, two spaces, path)' }
        $want = $Matches[1]; $rel = $Matches[2]
        if (-not (Test-NxRelPath $rel)) { return "unsafe path: $rel" }
        $p = Join-Path $Root ($rel -replace '/', '\')
        if (-not (Test-Path -LiteralPath $p)) { return "missing: $rel" }
        if ((Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant() -ne $want) { return "changed: $rel" }
    }
    return $null
}
function Find-NxProject([string]$Explicit, [string]$Root) {
    $cands = @()
    if ($Explicit) { $cands = @($Explicit) }
    else {
        $d = (Get-Location).Path
        while ($d) { if (Test-Path -LiteralPath (Join-Path $d 'manifests\project.manifest')) { $cands += $d; break }; $parent = Split-Path -Parent $d; if ($parent -eq $d) { break }; $d = $parent }
        if (-not $cands -and (Test-Path -LiteralPath (Join-Path $Root 'manifests\project.manifest'))) { $cands = @($Root) }
    }
    if ($cands.Count -eq 0) { return @{ Code = 'BOOT-006'; Msg = 'no Nexdra project found; use -Project PATH' } }
    $dir = (Resolve-Path -LiteralPath $cands[0] -ErrorAction SilentlyContinue)
    if (-not $dir) { return @{ Code = 'BOOT-006'; Msg = "project path not found: $($cands[0])" } }
    $keys = 'format_version', 'product', 'project_id', 'project_name', 'project_layout', 'bootloader_compatibility', 'marker'
    try { $m = Read-NxKv (Join-Path $dir.Path 'manifests\project.manifest') $keys } catch { return @{ Code = 'BOOT-006'; Msg = "invalid project manifest: $_" } }
    if ($m['product'] -ne 'Nexdra' -or $m['project_id'] -notmatch '^[A-Za-z0-9._-]{1,64}$') { return @{ Code = 'BOOT-006'; Msg = 'project manifest is not a Nexdra project manifest' } }
    foreach ($mk in @($m['marker'])) { if (-not (Test-NxRelPath $mk) -or -not (Test-Path -LiteralPath (Join-Path $dir.Path $mk))) { return @{ Code = 'BOOT-006'; Msg = "project marker missing: $mk" } } }
    return @{ Code = $null; Root = $dir.Path; Id = $m['project_id']; Name = $m['project_name'] }
}

# ---- Global command (UGCM, Windows). UNVERIFIED: never run on Windows. User-owned directory, no administrator rights.
$NxMark = 'rem nexdra-launcher v1'
function Get-NxBinDir { if ($env:NEXDRA_BIN_DIR) { return $env:NEXDRA_BIN_DIR }; return (Join-Path $env:LOCALAPPDATA 'Nexdra\bin') }
function Get-NxLauncher { return (Join-Path (Get-NxBinDir) 'nexdra.cmd') }
function Test-NxOurLauncher([string]$P) { if (-not (Test-Path -LiteralPath $P)) { return $false }; $l = @(Get-Content -LiteralPath $P -TotalCount 2); return ($l.Count -ge 2 -and $l[1].StartsWith($NxMark)) }
function Register-NxCommand([string]$Root, [bool]$AddPath) {
    $lp = Get-NxLauncher; $dir = Get-NxBinDir
    if ((Test-Path -LiteralPath $lp) -and -not (Test-NxOurLauncher $lp)) { [Console]::Error.WriteLine("Nexdra: $lp exists and was not created by Nexdra; left untouched. [BOOT-010]"); return 74 }
    try { New-Item -ItemType Directory -Force -Path $dir | Out-Null } catch { [Console]::Error.WriteLine("Nexdra: cannot create $dir ($_). Nothing was installed elsewhere. Set NEXDRA_BIN_DIR to a folder you can write and run again. [BOOT-010]"); return 74 }
    $dist = $Root.TrimEnd('\').Replace('%', '%%')
    $text = "@echo off`r`n$NxMark (generated by the Nexdra Bootstrap; deleting this file removes the command)`r`nset `"NEXDRA_DIST=$dist`"`r`nif not exist `"%NEXDRA_DIST%\START-NEXDRA-WINDOWS.cmd`" (`r`n  echo nexdra: the distribution recorded at install time is missing: %NEXDRA_DIST% 1>&2`r`n  echo nexdra: run START-NEXDRA-WINDOWS.cmd --register-command from its new location to repair. 1>&2`r`n  exit /b 75`r`n)`r`ncall `"%NEXDRA_DIST%\START-NEXDRA-WINDOWS.cmd`" %*`r`nexit /b %errorlevel%`r`n"
    try { [System.IO.File]::WriteAllText($lp, $text, (New-Object System.Text.ASCIIEncoding)) } catch { [Console]::Error.WriteLine("Nexdra: cannot write $lp ($_). [BOOT-010]"); return 74 }
    Write-Output "command installed: $lp -> $Root"
    $user = [Environment]::GetEnvironmentVariable('Path', 'User'); $has = $false
    if ($user) { foreach ($e in $user.Split(';')) { if ($e.TrimEnd('\') -ieq $dir.TrimEnd('\')) { $has = $true } } }
    if ($has) { return 0 }
    if (-not $AddPath) { Write-Output "WARNING: $dir is not on your User PATH, so typing 'nexdra' will not work yet. Run again with --add-path, or add it in Settings > Environment Variables."; return 0 }
    try {
        $bk = Join-Path $dir 'user-path.backup.txt'; [System.IO.File]::WriteAllText($bk, [string]$user)
        [Environment]::SetEnvironmentVariable('Path', ($(if ($user) { $user.TrimEnd(';') + ';' } else { '' }) + $dir), 'User')
        Write-Output "User PATH updated (previous value saved in $bk). Open a NEW terminal to use 'nexdra'."
    } catch { Write-Output "WARNING: could not update the User PATH ($_). Add $dir yourself." }
    return 0
}
function Unregister-NxCommand {
    $lp = Get-NxLauncher
    if (-not (Test-Path -LiteralPath $lp)) { [Console]::Error.WriteLine("Nexdra: no launcher at $lp [BOOT-011]"); return 75 }
    if (-not (Test-NxOurLauncher $lp)) { [Console]::Error.WriteLine("Nexdra: $lp was not created by Nexdra; not removed. [BOOT-011]"); return 75 }
    Remove-Item -LiteralPath $lp -Force
    Write-Output "command removed: $lp (user data and the PATH entry are left as they are)"
    return 0
}

function Invoke-NexdraBootstrap([string]$Root, [string[]]$Arguments) {
    $project = $null; $diagnose = $false; $verify = $false; $version = $false; $noHandoff = $false; $reg = $false; $unreg = $false; $addPath = $false; $pass = @()
    for ($i = 0; $i -lt $Arguments.Count; $i++) {
        switch ($Arguments[$i]) {
            '-Project' { $i++; $project = $Arguments[$i] }
            '--project' { $i++; $project = $Arguments[$i] }
            { $_ -in '-Diagnose', '--diagnose' } { $diagnose = $true }
            { $_ -in '-Verify', '--verify' } { $verify = $true }
            { $_ -in '-Version', '--version' } { $version = $true }
            { $_ -in '-NoHandoff', '--no-handoff' } { $noHandoff = $true }
            { $_ -in '-RegisterCommand', '--register-command' } { $reg = $true }
            { $_ -in '-UnregisterCommand', '--unregister-command' } { $unreg = $true }
            { $_ -in '-AddPath', '--add-path' } { $addPath = $true }
            '--' { if ($i + 1 -lt $Arguments.Count) { $pass = $Arguments[($i + 1)..($Arguments.Count - 1)] }; $i = $Arguments.Count }
            default { [Console]::Error.WriteLine("Nexdra: unknown option: $($Arguments[$i])"); return 2 }
        }
    }
    $dm = Join-Path $Root 'manifests\distribution.manifest'
    if (-not (Test-Path -LiteralPath $dm)) { return (Write-NxFail 'BOOT-004' 'manifests\distribution.manifest is missing') }
    try { $d = Read-NxKv $dm @('format_version', 'product', 'version', 'distribution_id', 'bootstrap_protocol', 'bootloader_protocol', 'require', 'entry_bootloader_posix', 'entry_rescue_posix') } catch { return (Write-NxFail 'BOOT-004' "invalid distribution manifest: $_") }
    if ($d['format_version'] -ne '1') { return (Write-NxFail 'BOOT-015' "unsupported manifest format: $($d['format_version'])") }
    $bad = Test-NxFiles $Root
    if ($bad) { return (Write-NxFail 'BOOT-005' $bad) }
    if ($version) { Write-Output "Nexdra $($d['version'])"; return 0 }
    if ($verify) { Write-Output 'every listed file matches manifests/files.sha256'; return 0 }
    if ($unreg) { return (Unregister-NxCommand) }
    if ($reg) { return (Register-NxCommand $Root $addPath) }
    $p = Find-NxProject $project $Root
    if ($p.Code) { return (Write-NxFail $p.Code $p.Msg) }
    $node = Get-Command node -ErrorAction SilentlyContinue
    if ($diagnose) {
        Write-Output "platform     Windows $([System.Environment]::OSVersion.Version) PowerShell $($PSVersionTable.PSVersion)"
        Write-Output "distribution $($d['distribution_id']) $($d['version']) (verified)"
        Write-Output "project      $($p.Name) id=$($p.Id) at $($p.Root)"
        Write-Output "node         $(if ($node) { $node.Source } else { 'not found' })"
        Write-Output 'bootloader   not available on Windows in this build'
        return 0
    }
    if (-not $node) { return (Write-NxFail 'BOOT-002' 'node was not found on PATH; install Node.js 22 or newer yourself') }
    if ($noHandoff) { Write-Output "checks passed: distribution verified, project $($p.Name). Not started (-NoHandoff)."; return 0 }
    Write-Output 'Windows: the Bootloader (failed-boot tracking, instances, recovery) is not available; starting the Nexdra command line directly.'
    $cli = Join-Path $p.Root 'interfaces\cli_typescript\nexdra.ts'
    if (-not (Test-Path -LiteralPath $cli)) { return (Write-NxFail 'BOOT-013' 'interfaces\cli_typescript\nexdra.ts is missing') }
    & $node.Source $cli @pass
    return $LASTEXITCODE
}
