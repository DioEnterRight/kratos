#Requires -Version 5.1
<#
.SYNOPSIS
    One-click build, health check and launch for KRATOS on Windows 11 (x64).

.DESCRIPTION
    Checks the Rust toolchain (1.97 or newer with the x86_64-pc-windows-msvc
    target and the MSVC linker), builds the size-optimised release binaries
    (opt-level "z", fat LTO, stripped) and copies them to dist\:

      kratos.exe  the program. GUI subsystem: a double-click opens the HUD and
                  never shows a console window.
      kratos.com  the console launcher (crate kratos-console). Shells resolve
                  `kratos` to it because PATHEXT lists .COM before .EXE; it
                  runs kratos.exe with the same arguments in this console,
                  waits, and passes the exit code on.

    Then it writes doctor-report.json and bench-report.json (through
    kratos.com), optionally registers the per-user sign-in startup entry
    through `kratos startup enable`, optionally adds dist\ to your user PATH,
    and launches the HUD with Start-Process so this terminal stays free.

    Nothing is installed silently: if rustup, the pinned toolchain, the MSVC
    target or the MSVC linker is missing, the script stops and prints the exact
    command to run (or installs the Rust pieces itself with -InstallToolchain).

.PARAMETER SkipBuild
    Do not run cargo; package the existing target\release\kratos.exe and
    kratos-console.exe into dist\.

.PARAMETER InstallToolchain
    Install the toolchain pinned in rust-toolchain.toml (and the MSVC target)
    with rustup when it is missing, instead of stopping with the command.

.PARAMETER Startup
    Register KRATOS to start minimized at sign-in without asking. Runs
    `kratos startup enable`, which writes
    HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Kratos (no elevation).
    Combine with -NoLaunch to only build and register.

.PARAMETER RemoveStartup
    Remove the sign-in startup entry (`kratos startup disable`).

.PARAMETER NoStartupPrompt
    Never ask about startup registration (unattended runs).

.PARAMETER NoLaunch
    Build and report, but do not open the HUD.

.PARAMETER AddToPath
    Add dist\ to your user PATH (HKCU, no elevation) so `kratos doctor`,
    `kratos ask ...` and `kratos mcp` work from any terminal.

.PARAMETER BenchEntries
    Synthetic memories stored by `kratos bench` before searching (50..20000).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -InstallToolchain -Startup
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -SkipBuild -NoStartupPrompt
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -AddToPath -NoLaunch
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$InstallToolchain,
    [switch]$Startup,
    [switch]$RemoveStartup,
    [switch]$NoStartupPrompt,
    [switch]$NoLaunch,
    [switch]$AddToPath,
    [ValidateRange(50, 20000)]
    [int]$BenchEntries = 2000
)

$ErrorActionPreference = 'Stop'
# kratos.exe prints UTF-8; decode its output as UTF-8 (no-op without a console).
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$minimumRust = [version]'1.97.0'
$msvcTarget = 'x86_64-pc-windows-msvc'

function Write-Step([string]$text) { Write-Host "`n==> $text" -ForegroundColor Cyan }
function Write-Note([string]$text) { Write-Host "    $text" }
function Write-Warn([string]$text) { Write-Host "    warning: $text" -ForegroundColor Yellow }
function Fail([string]$text) {
    Write-Host "`n[kratos] $text" -ForegroundColor Red
    exit 1
}

# Runs a native command and returns its combined output and exit code. Windows
# PowerShell 5.1 turns redirected stderr into terminating errors under
# ErrorActionPreference=Stop, so this relaxes it for the duration of the call.
function Invoke-Native {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$ArgumentList = @()
    )
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $FilePath @ArgumentList 2>&1 | ForEach-Object { "$_" }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    return [pscustomobject]@{ Output = @($output); ExitCode = $code }
}

# Runs a command whose stdout is JSON (stderr stays on the console) and parses it.
function Invoke-Json {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$ArgumentList = @()
    )
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $stdout = & $FilePath @ArgumentList
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    $text = (@($stdout) -join "`n").Trim()
    $parsed = $null
    if ($text) {
        try { $parsed = $text | ConvertFrom-Json } catch { $parsed = $null }
    }
    return [pscustomobject]@{ Text = $text; Json = $parsed; ExitCode = $code }
}

# ---------------------------------------------------------------- toolchain --
Write-Step 'Checking the Rust toolchain'

$pinned = $null
$toolchainFile = Join-Path $root 'rust-toolchain.toml'
if (Test-Path $toolchainFile) {
    $match = Select-String -Path $toolchainFile -Pattern '^\s*channel\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($match) { $pinned = $match.Matches[0].Groups[1].Value }
}
if (-not $pinned) { $pinned = $minimumRust.ToString() }
$installCommand = "rustup toolchain install $pinned --profile minimal --component clippy --component rustfmt --target $msvcTarget"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail @"
cargo was not found on PATH.
Install rustup (the default MSVC toolchain is what KRATOS targets), open a new
terminal, then run this script again:
    winget install --id Rustlang.Rustup -e
"@
}

$hasRustup = [bool](Get-Command rustup -ErrorAction SilentlyContinue)
if ($hasRustup) {
    $installed = (Invoke-Native -FilePath 'rustup' -ArgumentList @('toolchain', 'list')).Output -join "`n"
    if ($installed -notmatch ('(?m)^' + [regex]::Escape($pinned) + '-')) {
        if ($InstallToolchain) {
            Write-Note "installing Rust $pinned (pinned in rust-toolchain.toml)"
            & rustup toolchain install $pinned --profile minimal --component clippy --component rustfmt --target $msvcTarget
            if ($LASTEXITCODE -ne 0) { Fail "rustup could not install Rust $pinned (exit $LASTEXITCODE)." }
        } else {
            Fail @"
Rust $pinned (pinned in rust-toolchain.toml) is not installed. Run:
    $installCommand
or rerun this script with -InstallToolchain.
"@
        }
    }
} else {
    Write-Warn 'rustup was not found; rust-toolchain.toml cannot pin the toolchain, so the cargo on PATH is used as-is.'
}

$versionProbe = Invoke-Native -FilePath 'cargo' -ArgumentList @('--version')
$versionLine = ($versionProbe.Output | Where-Object { $_ -match '^cargo \d' } | Select-Object -First 1)
if ($versionProbe.ExitCode -ne 0 -or -not $versionLine) {
    Fail ("cargo --version failed:`n    " + ($versionProbe.Output -join "`n    ") + "`nInstall the pinned toolchain with:`n    $installCommand")
}
if ($versionLine -notmatch 'cargo (\d+)\.(\d+)\.(\d+)') { Fail "could not read the cargo version from: $versionLine" }
$cargoVersion = [version]('{0}.{1}.{2}' -f $Matches[1], $Matches[2], $Matches[3])
if ($cargoVersion -lt $minimumRust) {
    Fail "Rust $cargoVersion is too old; KRATOS needs $minimumRust or newer. Run:`n    $installCommand"
}
Write-Note $versionLine

$hostLine = (Invoke-Native -FilePath 'rustc' -ArgumentList @('-vV')).Output | Where-Object { $_ -match '^host:' } | Select-Object -First 1
$hostTriple = if ($hostLine) { $hostLine.Substring(5).Trim() } else { 'unknown' }
if ($hostTriple -ne $msvcTarget) {
    Write-Warn "host toolchain is $hostTriple; KRATOS is tuned for $msvcTarget."
}

if ($hasRustup) {
    $targets = (Invoke-Native -FilePath 'rustup' -ArgumentList @('target', 'list', '--installed')).Output -join "`n"
    if ($targets -notmatch [regex]::Escape($msvcTarget)) {
        if ($InstallToolchain) {
            & rustup target add $msvcTarget
            if ($LASTEXITCODE -ne 0) { Fail "rustup could not add the $msvcTarget target." }
        } else {
            Fail "the $msvcTarget target is missing. Run:`n    rustup target add $msvcTarget`nor rerun this script with -InstallToolchain."
        }
    }
    Write-Note "target $msvcTarget is installed"
}

# The MSVC linker comes from Visual Studio Build Tools ("Desktop development
# with C++"); cargo is useless without it on the MSVC toolchain.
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
Write-Note 'MSVC linker found'

# -------------------------------------------------------------------- build --
$releaseDir = Join-Path $root 'target\release'
$dist = Join-Path $root 'dist'
if ($SkipBuild) {
    Write-Step 'Using the existing build (-SkipBuild)'
} else {
    Write-Step 'Building kratos.exe + kratos.com (release: opt-level z, fat LTO, stripped)'
    $started = Get-Date
    & cargo build --release -p kratos-app -p kratos-console --locked
    if ($LASTEXITCODE -ne 0) { Fail 'cargo build failed; fix the error above and rerun.' }
    Write-Note ('built in {0:N0} s' -f ((Get-Date) - $started).TotalSeconds)
}
foreach ($built in 'kratos.exe', 'kratos-console.exe') {
    if (-not (Test-Path (Join-Path $releaseDir $built))) { Fail "expected binary not found: $(Join-Path $releaseDir $built)" }
}

# PE optional-header subsystem: 2 = Windows GUI, 3 = Windows console.
function Get-PeSubsystem([string]$path) {
    $bytes = [System.IO.File]::ReadAllBytes($path)
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    return [BitConverter]::ToUInt16($bytes, $pe + 0x5C)
}

Write-Step "Packaging dist\ (kratos.exe + kratos.com)"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$exe = Join-Path $dist 'kratos.exe'
$com = Join-Path $dist 'kratos.com'
try {
    Copy-Item (Join-Path $releaseDir 'kratos.exe') $exe -Force
    # The launcher ships as kratos.com next to kratos.exe (PATHEXT: .COM before .EXE).
    Copy-Item (Join-Path $releaseDir 'kratos-console.exe') $com -Force
} catch {
    Fail "could not update dist\ ($($_.Exception.Message)). Is KRATOS running from it? Quit it (Ctrl+Q, or Quit in the orb's menu) and rerun."
}
$sums = foreach ($name in 'kratos.exe', 'kratos.com') {
    $file = Join-Path $dist $name
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item $file).Length
    $kind = if ((Get-PeSubsystem $file) -eq 2) { 'GUI subsystem' } else { 'console subsystem' }
    Write-Note ("{0,-10} {1,10:N0} bytes  {2}  sha256 {3}" -f $name, $size, $kind, $hash)
    "$hash  $name"
}
[System.IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS'), (($sums -join "`n") + "`n"))
if ((Get-PeSubsystem $exe) -ne 2) { Write-Warn 'kratos.exe is not a GUI-subsystem binary; a double-click would open a console.' }
if ((Get-PeSubsystem $com) -ne 3) { Write-Warn 'kratos.com is not a console-subsystem binary; shells would not wait for it.' }
$sizeMb = [math]::Round((Get-Item $exe).Length / 1048576, 2)
# the same budget as .github/workflows/build-windows.yml
if ($sizeMb -gt 16.5) { Write-Warn "kratos.exe is $sizeMb MB, above the 16.5 MB budget." }
$info = (Get-Item $exe).VersionInfo
if ($info.ProductName -eq 'KRATOS') {
    Write-Note "embedded version resource: $($info.ProductName) $($info.ProductVersion)"
} else {
    Write-Warn 'kratos.exe has no KRATOS version resource (icon/manifest were not embedded by build.rs).'
}

# ------------------------------------------------------------------- doctor --
Write-Step 'kratos doctor --json'
$doctor = Invoke-Json -FilePath $com -ArgumentList @('doctor', '--json')
$doctorPath = Join-Path $root 'doctor-report.json'
$doctor.Text | Set-Content -Path $doctorPath -Encoding UTF8
if ($doctor.Json) {
    $d = $doctor.Json
    $configNote = if ($d.config_exists) { '' } else { ' (defaults; run `kratos config init` to create it)' }
    Write-Note ("healthy: {0}   config: {1}{2}" -f $d.ok, $d.config_path, $configNote)
    foreach ($c in @($d.checks)) {
        $level = "$($c.level)"
        $colour = 'Red'
        if ($level -eq 'Ok') { $colour = 'Green' } elseif ($level -eq 'Warn') { $colour = 'Yellow' }
        Write-Host ("    [{0,-4}] {1,-22} {2}" -f $level.ToUpper(), $c.label, $c.detail) -ForegroundColor $colour
    }
} else {
    Write-Warn "doctor did not print JSON (exit $($doctor.ExitCode)):"
    Write-Note $doctor.Text
}
Write-Note "saved $doctorPath"
if ($doctor.ExitCode -ne 0) { Write-Warn 'doctor reported a failed check (see above).' }

# -------------------------------------------------------------------- bench --
Write-Step "kratos bench --json --entries $BenchEntries"
$bench = Invoke-Json -FilePath $com -ArgumentList @('bench', '--json', '--entries', "$BenchEntries")
$benchPath = Join-Path $root 'bench-report.json'
$bench.Text | Set-Content -Path $benchPath -Encoding UTF8
if ($bench.Json) {
    $m = $bench.Json.memory
    Write-Note ("Cerebro ({0} entries): search p50 {1} ms, p95 {2} ms; remember total {3} ms" -f $m.entries, $m.search.p50_ms, $m.search.p95_ms, $m.remember_total_ms)
    Write-Note ("embeddings {0} us/call; telemetry snapshot p50 {1} ms" -f $m.embed_us_per_call, $bench.Json.telemetry.p50_ms)
} else {
    Write-Warn "bench did not print JSON (exit $($bench.ExitCode))."
}
Write-Note "saved $benchPath"

# ------------------------------------------------------------------ startup --
if ($RemoveStartup) {
    Write-Step 'Removing the sign-in startup entry (kratos startup disable)'
    $result = Invoke-Native -FilePath $com -ArgumentList @('startup', 'disable')
    $result.Output | ForEach-Object { Write-Note $_ }
    if ($result.ExitCode -ne 0) { Write-Warn "kratos startup disable exited with $($result.ExitCode)." }
}

$wantStartup = $false
if ($Startup) {
    $wantStartup = $true
} elseif (-not $NoStartupPrompt -and -not $RemoveStartup) {
    try {
        $answer = Read-Host 'Start KRATOS minimized at sign-in (HKCU Run key, no admin needed)? [y/N]'
        $wantStartup = ($answer -match '^(y|yes)$')
    } catch {
        $wantStartup = $false
    }
}
if ($wantStartup) {
    Write-Step 'Registering sign-in startup (kratos startup enable)'
    $result = Invoke-Native -FilePath $com -ArgumentList @('startup', 'enable')
    $result.Output | ForEach-Object { Write-Note $_ }
    if ($result.ExitCode -ne 0) {
        Write-Warn "kratos startup enable exited with $($result.ExitCode); startup was not registered."
    } else {
        Write-Note 'remove it any time with:  .\dist\kratos startup disable'
    }
}

# --------------------------------------------------------------------- PATH --
$onPath = ($env:Path -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ieq $dist.TrimEnd('\')) }).Count -gt 0
if ($AddToPath) {
    Write-Step 'Adding dist\ to your user PATH'
    # Read and written as it is stored: [Environment] would replace every %VARIABLE% by its value.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    $userPath = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $entries = @($userPath -split ';' | Where-Object { $_ })
    if ($entries | Where-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -ieq $dist.TrimEnd('\') }) {
        Write-Note "already on your user PATH: $dist"
    } else {
        $key.SetValue('Path', (($entries + $dist) -join ';'), 'ExpandString')
        # Setting and removing a variable tells running programs that the environment changed.
        [Environment]::SetEnvironmentVariable('KRATOS_PATH_CHANGED', '1', 'User')
        [Environment]::SetEnvironmentVariable('KRATOS_PATH_CHANGED', $null, 'User')
        Write-Note "added $dist (new terminals pick it up; 'kratos' then runs kratos.com from anywhere)"
    }
    $key.Dispose()
    $env:Path = "$env:Path;$dist"
    $onPath = $true
}

# ------------------------------------------------------------------- launch --
$cliHint = if ($onPath) { 'kratos' } else { '.\dist\kratos' }
if ($NoLaunch) {
    Write-Step 'Done (-NoLaunch: HUD not opened)'
    Write-Note 'open the HUD:  double-click dist\kratos.exe   (or type: .\dist\kratos)'
    Write-Note "console tools: $cliHint doctor | $cliHint ask `"what time is it`" | $cliHint capabilities"
    exit 0
}

Write-Step 'Launching the KRATOS HUD'
$proc = Start-Process -FilePath $exe -ArgumentList 'run' -WorkingDirectory $dist -PassThru
Start-Sleep -Milliseconds 2000
if ($proc.HasExited) {
    if ($proc.ExitCode -eq 0) {
        Write-Note 'KRATOS was already running; the existing HUD was brought to the front.'
    } else {
        $logs = Join-Path $env:APPDATA 'Kratos\logs'
        Fail ("The HUD exited immediately with code {0}. Check {1} and the doctor report above; MCP and CLI modes work without a GPU window." -f $proc.ExitCode, $logs)
    }
} else {
    Write-Note "HUD running (PID $($proc.Id)). Alt+Space summons it, double-tap Esc is the hard stop, Ctrl+Q quits."
}
Write-Note "console tools from this terminal:  $cliHint doctor | $cliHint ask `"what time is it`" | $cliHint capabilities"
if (-not $onPath) { Write-Note 'type `kratos` from any folder: rerun with -AddToPath' }
exit 0
