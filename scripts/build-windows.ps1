#Requires -Version 5.1
<#
.SYNOPSIS
    One-click handoff for building and trying KRATOS on Windows 11 (x64).

.DESCRIPTION
    Checks the Rust toolchain (1.89+ with the x86_64-pc-windows-msvc target),
    builds the release binary, runs `kratos doctor --json` and
    `kratos bench --json`, optionally registers the per-user startup entry and
    launches the HUD.

    Nothing is installed silently: if rustup or the MSVC target is missing the
    script stops and prints the exact command to run.

.PARAMETER SkipBuild
    Do not run cargo; use the existing target\release\kratos.exe.

.PARAMETER Startup
    Register HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Kratos
    (runs `kratos run --minimized` at sign-in, same value the app writes
    itself). Combine with -NoLaunch to only register.
    register.

.PARAMETER NoLaunch
    Build and report, but do not open the HUD.

.PARAMETER NoStartupPrompt
    Never ask about startup registration (useful for unattended runs).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Startup -NoLaunch
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$Startup,
    [switch]$NoLaunch,
    [switch]$NoStartupPrompt
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Write-Step([string]$text) { Write-Host "`n==> $text" -ForegroundColor Cyan }
function Fail([string]$text) {
    Write-Host "`n[kratos] $text" -ForegroundColor Red
    exit 1
}

# ---------------------------------------------------------------- toolchain --
Write-Step 'Checking the Rust toolchain'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail @'
cargo was not found on PATH.
Install Rust 1.89 or newer from https://rustup.rs (the default MSVC toolchain
is what Kratos targets), open a new terminal, then run this script again:
    winget install --id Rustlang.Rustup -e
'@
}

$versionLine = (& cargo --version) 2>$null
if ($versionLine -notmatch 'cargo (\d+)\.(\d+)\.(\d+)') { Fail "could not read the cargo version from: $versionLine" }
$cargoVersion = [version]("{0}.{1}.{2}" -f $Matches[1], $Matches[2], $Matches[3])
if ($cargoVersion -lt [version]'1.89.0') {
    Fail "Rust $cargoVersion is too old; Kratos needs 1.89 or newer. Run: rustup update stable"
}
Write-Host "    $versionLine"

$hostTriple = (& rustc -vV | Select-String '^host:').ToString().Replace('host:', '').Trim()
if ($hostTriple -ne 'x86_64-pc-windows-msvc') {
    Write-Host "    warning: host toolchain is $hostTriple; Kratos is tuned for x86_64-pc-windows-msvc." -ForegroundColor Yellow
}
$installedTargets = (& rustup target list --installed) 2>$null
if (-not ($installedTargets -match 'x86_64-pc-windows-msvc')) {
    Fail "the x86_64-pc-windows-msvc target is missing. Run: rustup target add x86_64-pc-windows-msvc"
}
Write-Host '    target x86_64-pc-windows-msvc is installed'

# The MSVC linker is required even though cargo is present when the "Desktop
# development with C++" workload is missing.
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $hasLinker = $false
    if (Test-Path $vswhere) {
        $install = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($install) { $hasLinker = $true }
    }
    if (-not $hasLinker) {
        Fail @'
No MSVC linker was found. Install "Visual Studio Build Tools" with the
"Desktop development with C++" workload:
    winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
Then reopen this terminal and rerun the script.
'@
    }
}

# -------------------------------------------------------------------- build --
if ($SkipBuild) {
    Write-Host "`n    -SkipBuild: using the existing target\release\kratos.exe"
} else {
    Write-Step 'Building kratos (release, size-optimised, LTO)'
    & cargo build --release -p kratos-app
    if ($LASTEXITCODE -ne 0) { Fail 'cargo build failed; fix the error above and rerun.' }
}

$exe = Join-Path $root 'target\release\kratos.exe'
if (-not (Test-Path $exe)) { Fail "expected binary not found: $exe" }
$sizeMb = [math]::Round((Get-Item $exe).Length / 1MB, 2)
Write-Host "    $exe  ($sizeMb MB)"
if ($sizeMb -gt 22) {
    Write-Host "    warning: binary is above the 22 MB budget." -ForegroundColor Yellow
}

# ------------------------------------------------------------------- doctor --
Write-Step 'kratos doctor --json'
$doctorJson = & $exe doctor --json
$doctorCode = $LASTEXITCODE
$doctorJson | Set-Content -Path (Join-Path $root 'doctor-report.json') -Encoding UTF8
$doctor = $doctorJson | ConvertFrom-Json
Write-Host ("    healthy: {0}   config: {1}{2}" -f $doctor.ok, $doctor.config_path, $(if ($doctor.config_exists) { '' } else { ' (defaults; run `kratos config init` to edit)' }))
foreach ($c in $doctor.checks) {
    $colour = switch ($c.level) { 'Ok' { 'Green' } 'Warn' { 'Yellow' } default { 'Red' } }
    Write-Host ("    [{0,-4}] {1,-20} {2}" -f $c.level.ToUpper(), $c.label, $c.detail) -ForegroundColor $colour
}
Write-Host '    saved doctor-report.json'
if ($doctorCode -ne 0) { Write-Host '    warning: doctor reported a failed check.' -ForegroundColor Yellow }

# -------------------------------------------------------------------- bench --
Write-Step 'kratos bench --json'
$benchJson = & $exe bench --json
$benchJson | Set-Content -Path (Join-Path $root 'bench-report.json') -Encoding UTF8
$bench = $benchJson | ConvertFrom-Json
Write-Host ("    Cerebro ({0} entries): search p50 {1} ms, p95 {2} ms; remember total {3} ms" -f $bench.memory.entries, $bench.memory.search.p50_ms, $bench.memory.search.p95_ms, $bench.memory.remember_total_ms)
Write-Host ("    embeddings {0} us/call; telemetry snapshot p50 {1} ms" -f $bench.memory.embed_us_per_call, $bench.telemetry.p50_ms)
Write-Host '    saved bench-report.json'

# ------------------------------------------------------------------ startup --
$wantStartup = $false
if ($Startup) {
    $wantStartup = $true
} elseif (-not $NoStartupPrompt) {
    $answer = Read-Host 'Register Kratos to start at sign-in (HKCU Run key)? [y/N]'
    $wantStartup = ($answer -match '^(y|yes)$')
}
if ($wantStartup -and -not $Startup) {
    # The HUD exposes startup through the native HKCU writer; from this script we
    # use the same per-user key so no extra elevation is needed.
    Write-Step 'Registering startup'
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    New-Item -Path $runKey -Force | Out-Null
    Set-ItemProperty -Path $runKey -Name 'Kratos' -Value ("`"{0}`" run --minimized" -f $exe)
    Write-Host "    HKCU\...\Run\Kratos -> `"$exe`" run --minimized"
    Write-Host '    (remove it any time with: Remove-ItemProperty -Path HKCU:\Software\Microsoft\Windows\CurrentVersion\Run -Name Kratos)'
}

# ------------------------------------------------------------------- launch --
if ($NoLaunch) {
    Write-Step 'Done (-NoLaunch: HUD not opened)'
    Write-Host '    run it with:  .\target\release\kratos.exe run'
} else {
    Write-Step 'Launching the KRATOS HUD (close the window or press Esc to exit)'
    & $exe run
    if ($LASTEXITCODE -ne 0) {
        Fail 'The HUD exited with an error. `kratos doctor --json` above lists platform checks; MCP and CLI modes work without a GPU window.'
    }
}
