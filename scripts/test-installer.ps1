<#
.SYNOPSIS
    CI-only end-to-end test of kratos-setup.exe: install, upgrade over a running copy, uninstall.

.DESCRIPTION
    Installs silently with both optional tasks, runs harmless commands from the installed
    folder, upgrades while an MCP server (and, when the runner can show it, the HUD) is running,
    uninstalls silently and asserts that nothing is left except the user's data.

    It changes the current user's profile, so it refuses to run outside GitHub Actions.

.PARAMETER Setup
    The installer to test.
.PARAMETER Upgrade
    A second installer with a higher version, installed over the first.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Setup,
    [Parameter(Mandatory = $true)][string]$Upgrade,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$UpgradeVersion,
    [string]$LogDir = 'installer-logs'
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'this test installs and uninstalls KRATOS; run it on a CI runner only' }

$Setup = (Resolve-Path $Setup).Path
$Upgrade = (Resolve-Path $Upgrade).Path
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
$LogDir = (Resolve-Path $LogDir).Path

$app = Join-Path $env:LOCALAPPDATA 'Programs\KRATOS'
$exe = Join-Path $app 'kratos.exe'
$com = Join-Path $app 'kratos.com'
$data = Join-Path $env:APPDATA 'Kratos'
$startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) 'KRATOS.lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('Desktop')) 'KRATOS.lnk'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$arpKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7B0E5C52-3A1F-4C8B-9D6E-2F4A8C91D5E3}_is1'

function Assert([bool]$condition, [string]$message) {
    if (-not $condition) { throw "installer test failed: $message" }
    Write-Host "  ok: $message"
}
function Invoke-Setup([string]$path, [string]$log, [string[]]$extra = @()) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$LogDir\$log`"") + $extra
    $process = Start-Process -FilePath $path -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(180000)) { $process.Kill(); throw "$log did not finish within 180 s" }
    return $process.ExitCode
}
function Installed-Processes {
    @(Get-Process kratos, kratos.com -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith("$app\", 'OrdinalIgnoreCase') })
}

Write-Host '== install'
Assert ((Invoke-Setup $Setup 'install.log' @('/TASKS="desktopicon,startup"')) -eq 0) 'setup exit code 0'
foreach ($file in $exe, $com, (Join-Path $app 'THIRD-PARTY-NOTICES.txt'), $startMenu, $desktop) { Assert (Test-Path $file) "exists: $file" }
$run = (Get-ItemProperty $runKey).Kratos
Assert ($run -eq "`"$exe`" --startup") "Run entry written the way the app writes it: $run"
$arp = Get-ItemProperty $arpKey
Assert ($arp.DisplayName -eq 'KRATOS' -and $arp.Publisher -eq 'Kratos contributors' -and $arp.DisplayVersion -eq $Version) "Apps list: $($arp.DisplayName) $($arp.DisplayVersion) by $($arp.Publisher)"

Write-Host '== installed binaries'
$out = & $com --version
Assert ($LASTEXITCODE -eq 0 -and "$out" -match [regex]::Escape($Version)) "kratos.com --version: $out"
& $com capabilities --json | Out-Null
Assert ($LASTEXITCODE -eq 0) 'kratos.com capabilities'
& $com doctor --json | Set-Content -Encoding utf8 (Join-Path $LogDir 'doctor.json')
Write-Host "  kratos.com doctor exit $LASTEXITCODE (informational on a bare runner)"
New-Item -ItemType Directory -Force -Path $data | Out-Null
$sentinel = Join-Path $data 'installer-test-sentinel.txt'
Set-Content -Path $sentinel -Value 'owner data'

Write-Host '== upgrade over a running copy'
# An MCP server has no window and waits on stdin: the hardest kind to close.
$info = [System.Diagnostics.ProcessStartInfo]::new($exe, 'mcp')
$info.UseShellExecute = $false
$info.RedirectStandardInput = $true
$info.RedirectStandardOutput = $true
$mcp = [System.Diagnostics.Process]::Start($info)
$hud = Start-Process -FilePath $exe -ArgumentList 'run', '--minimized' -PassThru
Start-Sleep -Seconds 8
$hudRan = -not $hud.HasExited
Assert (-not $mcp.HasExited) 'MCP server is running before the upgrade'
if (-not $hudRan) { Write-Host "::warning::the HUD did not stay up on this runner (exit $($hud.ExitCode)): closing a running HUD was not exercised" }

Assert ((Invoke-Setup $Upgrade 'upgrade.log') -eq 0) 'upgrade exit code 0'
Assert ($mcp.WaitForExit(10000)) 'the MCP server was closed by the upgrade'
Assert ((Get-ItemProperty $arpKey).DisplayVersion -eq $UpgradeVersion) "version is now $UpgradeVersion"
Assert ((Get-ItemProperty $runKey).Kratos -eq "`"$exe`" --startup") 'Run entry kept'
Assert (Test-Path $sentinel) 'data kept by the upgrade'
if ($hudRan) {
    Assert ($hud.WaitForExit(10000)) 'the old HUD was closed by the upgrade'
    Start-Sleep -Seconds 5
    $again = @(Installed-Processes | Where-Object { $_.Id -ne $hud.Id })
    if ($again.Count) { Write-Host "  ok: KRATOS was started again (pid $($again[0].Id))" }
    else { Write-Host '::warning::KRATOS was not running 5 s after the upgrade restarted it' }
}

Write-Host '== uninstall (while running, with a full access task)'
# Stands in for `kratos full-access on`. The runner is an administrator, so removal must succeed.
$action = New-ScheduledTaskAction -Execute $exe -Argument '--elevated'
Register-ScheduledTask -TaskPath '\KRATOS\' -TaskName 'FullAccess' -Action $action -Force | Out-Null
$uninstaller = Join-Path $app 'unins000.exe'
Assert (Test-Path $uninstaller) 'uninstaller present'
# unins000.exe continues in a temporary copy of itself, so wait for the result, not the process.
Start-Process -FilePath $uninstaller -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$LogDir\uninstall.log`"" -Wait
$deadline = (Get-Date).AddSeconds(90)
while (((Test-Path $app) -or (Test-Path $arpKey)) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
$left = if (Test-Path $app) { (Get-ChildItem -Recurse -Force $app | ForEach-Object FullName) -join ', ' } else { '' }
Assert (-not (Test-Path $app)) "install folder removed $left"
Assert (-not (Test-Path $arpKey)) 'Apps list entry removed'
Assert (-not (Test-Path $startMenu)) 'Start menu shortcut removed'
Assert (-not (Test-Path $desktop)) 'desktop shortcut removed'
Assert ($null -eq (Get-ItemProperty $runKey -ErrorAction SilentlyContinue).Kratos) 'Run entry removed'
Assert ($null -eq (Get-ScheduledTask -TaskPath '\KRATOS\' -TaskName 'FullAccess' -ErrorAction SilentlyContinue)) 'full access task removed'
Assert (@(Installed-Processes).Count -eq 0) 'no process left'
Assert (Test-Path $sentinel) "user data kept: $data"
Write-Host 'installer: install, upgrade and uninstall passed'
exit 0
