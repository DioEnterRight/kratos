<#
.SYNOPSIS
    Checks a published KRATOS release the way a careful user would, and prints one table.

.DESCRIPTION
    Downloads every asset of the release into a new temporary folder (left there afterwards) and
    checks: all expected files are attached and complete, each one matches SHA256SUMS or its own
    .sha256, the Windows binaries were built from this tag by this repository
    (gh attestation verify), and the version inside the binaries. Only when those pass does it run
    `kratos.com --version` and `kratos.com doctor` from that folder, with their settings and logs in
    the folder too. Nothing is installed.

    Needs the GitHub CLI, signed in. Exit code 0 when every check passed, 1 otherwise.

.PARAMETER Folder
    Check the files in this folder instead of a published release. The attestation is then not
    checked, and the phone packages may be missing.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\check-release.ps1 -Tag v0.2.6
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidatePattern('^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')][string]$Tag,
    [string]$Repo = 'DioEnterRight/kratos',
    [string]$Folder
)

# Runs in Windows PowerShell 5.1 and PowerShell 7. gh reports through exit codes, not exceptions.
$ErrorActionPreference = 'Stop'
$version = $Tag.Substring(1)
$rows = New-Object System.Collections.Generic.List[object]
function Add-Row([string]$result, [string]$what, [string]$detail) {
    $rows.Add([pscustomobject]@{ Result = $result; Check = $what; Detail = $detail })
}
function Add-Check([bool]$passed, [string]$what, [string]$detail) {
    Add-Row $(if ($passed) { 'pass' } else { 'FAIL' }) $what $detail
}
# Start a program with redirected, closed input: kratos.com then never waits for Enter, not even
# in a hidden console. Returns the exit code ($null after a timeout) and the output.
function Invoke-Program([string]$path, [string]$arguments, [int]$seconds) {
    $info = New-Object System.Diagnostics.ProcessStartInfo $path, $arguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $info.WorkingDirectory = Split-Path -Parent $path
    $process = [System.Diagnostics.Process]::Start($info)
    $process.StandardInput.Close()
    $output = $process.StandardOutput.ReadToEndAsync()
    $errors = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit($seconds * 1000)) {
        # kratos.com runs kratos.exe: end the whole tree that was started here.
        & "$env:SystemRoot\System32\taskkill.exe" /PID $process.Id /T /F 2>&1 | Out-Null
        return [pscustomobject]@{ Code = $null; Output = ''; Errors = "no answer within $seconds s" }
    }
    $process.WaitForExit()
    [pscustomobject]@{ Code = $process.ExitCode; Output = $output.Result.Trim(); Errors = $errors.Result.Trim() }
}

$windows = 'kratos-setup.exe', 'kratos.exe', 'kratos.com'
$phones = [ordered]@{ 'Android package' = 'kratos-android*.apk'; 'iOS package' = 'kratos-ios*.ipa' }

# ---- Get the files -------------------------------------------------------------------------
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("kratos-release-$Tag-" + [System.IO.Path]::GetRandomFileName())
$files = Join-Path $work 'files'
New-Item -ItemType Directory -Path $files | Out-Null
if ($Folder) {
    Copy-Item -Path (Join-Path (Resolve-Path $Folder).Path '*') -Destination $files
} else {
    $json = gh release view $Tag --repo $Repo --json 'isDraft,isPrerelease,assets'
    if ($LASTEXITCODE -ne 0) { throw "release $Tag was not found in $Repo" }
    $release = ($json -join "`n") | ConvertFrom-Json
    Add-Check (-not $release.isDraft) 'published' $(if ($release.isDraft) { 'still a draft' } elseif ($release.isPrerelease) { 'as a prerelease' } else { 'as a release' })
    gh release download $Tag --repo $Repo --dir $files
    if ($LASTEXITCODE -ne 0) { throw "downloading the assets of $Tag failed" }
    foreach ($asset in $release.assets) {
        $file = Join-Path $files $asset.name
        $length = if (Test-Path -LiteralPath $file) { (Get-Item -LiteralPath $file).Length } else { 0 }
        if ($length -ne $asset.size) { Add-Check $false "download: $($asset.name)" "$length of $($asset.size) bytes" }
    }
}
$names = @(Get-ChildItem -File $files | ForEach-Object Name)

$missing = @(@($windows) + 'THIRD-PARTY-NOTICES.txt', 'SHA256SUMS' | Where-Object { $names -notcontains $_ })
Add-Check ($missing.Count -eq 0) 'Windows files attached' $(if ($missing) { "missing: $($missing -join ', ')" } else { "$($names.Count) files in all" })
foreach ($phone in $phones.Keys) {
    $found = @($names | Where-Object { $_ -like $phones[$phone] })
    if ($found.Count -eq 0 -and $Folder) { Add-Row 'skipped' $phone 'not in this folder' }
    else { Add-Check ($found.Count -eq 1) $phone $(if ($found) { $found -join ', ' } else { 'missing' }) }
}

# ---- Checksums -----------------------------------------------------------------------------
$expected = @{}
foreach ($list in $names | Where-Object { $_ -eq 'SHA256SUMS' -or $_ -like '*.sha256' }) {
    foreach ($line in Get-Content -LiteralPath (Join-Path $files $list)) {
        if ($line -match '^\s*$') { continue }
        if ($line -match '^([0-9A-Fa-f]{64}) [ *](.+)$') { $expected[$Matches[2]] = $Matches[1].ToLowerInvariant() }
        else { Add-Check $false "checksums: $list" "unreadable line: $line" }
    }
}
$intact = @{}
foreach ($name in $names | Where-Object { $_ -ne 'SHA256SUMS' -and $_ -notlike '*.sha256' }) {
    $hash = (Get-FileHash -LiteralPath (Join-Path $files $name) -Algorithm SHA256).Hash.ToLowerInvariant()
    $intact[$name] = $expected[$name] -eq $hash
    Add-Check $intact[$name] "checksum: $name" $(if ($intact[$name]) { $hash } elseif ($expected[$name]) { "is $hash, should be $($expected[$name])" } else { 'no checksum covers this file' })
}
foreach ($name in $expected.Keys | Where-Object { $names -notcontains $_ }) { Add-Check $false "checksum: $name" 'listed, but the file is not attached' }

# ---- Built by this repository, from this tag -------------------------------------------------
$trusted = @{}
foreach ($name in $windows | Where-Object { $names -contains $_ }) {
    if ($Folder) { $trusted[$name] = $true; Add-Row 'skipped' "attestation: $name" 'only published files have one'; continue }
    $ErrorActionPreference = 'Continue' # 5.1 turns redirected native stderr into errors
    $said = gh attestation verify (Join-Path $files $name) --repo $Repo --source-ref "refs/tags/$Tag" --signer-workflow "$Repo/.github/workflows/build-windows.yml" 2>&1
    $trusted[$name] = $LASTEXITCODE -eq 0
    $ErrorActionPreference = 'Stop'
    Add-Check $trusted[$name] "attestation: $name" $(if ($trusted[$name]) { "built from refs/tags/$Tag" } else { "$($said | Where-Object { "$_".Trim() } | Select-Object -Last 1)" })
}

# ---- What is inside --------------------------------------------------------------------------
foreach ($name in $windows | Where-Object { $names -contains $_ }) {
    $inside = "$((Get-Item -LiteralPath (Join-Path $files $name)).VersionInfo.ProductVersion)".Trim()
    Add-Check ($inside -eq $version) "version inside $name" $inside
}

$runnable = 'kratos.exe', 'kratos.com' | ForEach-Object { $intact[$_] -and $trusted[$_] }
if ($runnable -contains $false) {
    Add-Check $false 'kratos.com --version and doctor' 'not started: a check above failed'
} else {
    # Settings, logs and memory of these runs stay in the temporary folder.
    $before = $env:APPDATA, $env:KRATOS_CONFIG
    try {
        $env:APPDATA = Join-Path $work 'data'
        $env:KRATOS_CONFIG = Join-Path $work 'data\kratos.toml'
        New-Item -ItemType Directory -Path $env:APPDATA | Out-Null
        $com = Join-Path $files 'kratos.com'
        $run = Invoke-Program $com '--version' 60
        Add-Check ($run.Code -eq 0 -and $run.Output -match "(^|\s)$([regex]::Escape($version))(\s|$)") 'kratos.com --version' "$($run.Output)$($run.Errors)"

        # The doctor's own exit code says whether this PC is set up; here only its report counts.
        $run = Invoke-Program $com 'doctor --json' 180
        $doctor = try { $run.Output | ConvertFrom-Json } catch { $null }
        if ($doctor -and @($doctor.checks).Count) {
            $bad = @($doctor.checks | Where-Object { $_.level -eq 'Fail' } | ForEach-Object label)
            Add-Check $true 'kratos.com doctor' "$(@($doctor.checks).Count) checks ran$(if ($bad) { "; this PC fails: $($bad -join ', ')" })"
        } else { Add-Check $false 'kratos.com doctor' "no report (exit $($run.Code)) $($run.Errors)" }
    } finally { $env:APPDATA, $env:KRATOS_CONFIG = $before }
}

# ---- Verdict ---------------------------------------------------------------------------------
$source = if ($Folder) { "files in $Folder" } else { $Repo }
Write-Output "KRATOS $Tag ($source)"
Write-Output ($rows | Format-Table -AutoSize -Wrap | Out-String -Width 200).TrimEnd()
Write-Output ''
Write-Output "Files: $files"
$failed = @($rows | Where-Object Result -eq 'FAIL').Count
if ($failed) { Write-Output "FAILED: $failed of $($rows.Count) checks"; exit 1 }
Write-Output $(if ($Folder) { 'PASSED (local files; the attestation was not checked)' } else { 'PASSED' })
exit 0
