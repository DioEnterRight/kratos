<#
.SYNOPSIS
    CI-only end-to-end test of kratos-setup.exe: install, upgrade over a running copy, uninstall.

.DESCRIPTION
    Installs silently with both optional tasks, runs harmless commands from the installed
    folder, upgrades while an MCP server (and, when the runner can show it, the HUD) is running,
    uninstalls silently and asserts that nothing is left except the user's data.

    Full access is switched on for real in between: who may change the protected copy and its
    task, what a program with normal rights can do with them, the pause after an update, the
    entry of an older version, and that the uninstaller removes everything.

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

# One run shows every failed check; the script fails at its end when there was one. It stops early
# only where nothing that follows could mean anything (a setup or program that hangs).
$failed = [System.Collections.Generic.List[string]]::new()
function Assert([bool]$condition, [string]$message) {
    if ($condition) { Write-Host "  ok: $message"; return }
    $failed.Add($message)
    Write-Host "::error::installer test failed: $message"
}
function Invoke-Setup([string]$path, [string]$log, [string[]]$extra = @()) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$LogDir\$log`"") + $extra
    $process = Start-Process -FilePath $path -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(180000)) { $process.Kill(); throw "$log did not finish within 180 s" }
    return $process.ExitCode
}
# Runs a program to its end with captured output, also a GUI-subsystem one like kratos.exe.
function Run([string]$file, [string]$arguments, [int]$seconds = 60) {
    $info = [System.Diagnostics.ProcessStartInfo]::new($file, $arguments)
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit($seconds * 1000)) { $process.Kill(); throw "$file $arguments did not finish within $seconds s" }
    return [pscustomobject]@{ Code = $process.ExitCode; Out = $stdout.Result.Trim(); Err = $stderr.Result.Trim() }
}
# '' for a file that is missing, so that the check fails and the script goes on.
function Hash([string]$file) { if (Test-Path $file) { (Get-FileHash $file).Hash } else { '' } }
function Full-Access([string]$action) { Run $exe "full-access $action" }
function Full-Access-Task { Get-ScheduledTask -TaskPath '\KRATOS\' -TaskName 'FullAccess' -ErrorAction SilentlyContinue }
function Uninstall([string]$log, [string[]]$extra = @()) {
    $uninstaller = Join-Path $app 'unins000.exe'
    Assert (Test-Path $uninstaller) 'uninstaller present'
    # unins000.exe continues in a temporary copy of itself, so wait for the result, not the process.
    Start-Process -FilePath $uninstaller -ArgumentList (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$LogDir\$log`"") + $extra) -Wait
    $deadline = (Get-Date).AddSeconds(90)
    while (((Test-Path $app) -or (Test-Path $arpKey)) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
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
# What `file_controller trash` leaves behind: the user's own file and the list of original places.
$trash = Join-Path $data 'trash'
New-Item -ItemType Directory -Force -Path $trash | Out-Null
Set-Content -Path (Join-Path $trash '1766480000000-letter.txt') -Value 'dear reader'
Set-Content -Path (Join-Path $trash 'manifest.jsonl') -Value '{}'

Write-Host '== programs started with normal rights'
$echo = Run $exe '--normal-rights cmd.exe /D /C "echo to-stdout& echo to-stderr 1>&2& exit 5"'
Assert ($echo.Code -eq 5 -and $echo.Out -eq 'to-stdout' -and $echo.Err -eq 'to-stderr') "exit code and output pass through: $($echo.Code) $($echo.Out) $($echo.Err)"
$groups = (Run $exe '--normal-rights whoami.exe /groups /fo csv').Out
Assert ($groups -match 'S-1-16-8192') 'the program has medium integrity'
Assert ($groups -match '"S-1-5-32-544","Group used for deny only"') 'the program is no administrator'

Write-Host '== DLLs beside kratos.exe are not loaded'
$planted = 'dwmapi.dll', 'powrprof.dll', 'wlanapi.dll', 'iphlpapi.dll', 'uiautomationcore.dll' | ForEach-Object { Join-Path $app $_ }
foreach ($dll in $planted) { Set-Content -Path $dll -Value 'not a library' }
$planting = Run $exe '--version'
# Not `$version`: that is the [string] parameter $Version, which turns the result into text.
Assert ($planting.Code -eq 0 -and $planting.Out -match [regex]::Escape($Version)) "kratos.exe starts beside planted DLLs: $($planting.Code) $($planting.Out) $($planting.Err)"
$planted | Remove-Item

Write-Host '== full access'
$vault = Join-Path $env:ProgramFiles 'KRATOS Full Access'
$copy = Join-Path $vault 'kratos.exe'
Assert ((Full-Access 'status').Out -match '^full access: off') 'off after a fresh install'
$on = Full-Access 'on'
Assert ($on.Code -eq 0) "switched on: $($on.Out) $($on.Err)"
Assert ($on.Out -match 'could still steer KRATOS') 'what remains possible is said'
Assert ((Hash $copy) -eq (Hash $exe)) 'the protected copy is the installed build'
Assert (@(Get-Content (Join-Path $vault 'origin.txt') -Encoding utf8 -ErrorAction SilentlyContinue)[0] -eq $exe) 'the origin is recorded'
$inVault = @(Get-ChildItem $vault -ErrorAction SilentlyContinue)
Assert ($inVault.Count -eq 2) "nothing else in the folder: $($inVault.Name -join ', ')"
if (-not (Test-Path $copy) -or -not (Full-Access-Task)) { throw "full access was not set up, so nothing after this can be tested; failed so far: $($failed -join '; ')" }
foreach ($path in $vault, $copy) {
    $acl = Get-Acl $path
    Write-Host "  $path $($acl.Sddl)"
    Assert ($acl.AreAccessRulesProtected) 'no rights are inherited'
    Assert ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -eq 'S-1-5-32-544') 'Administrators own it'
    $writers = $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier]) |
        Where-Object { ($_.FileSystemRights -band ([System.Security.AccessControl.FileSystemRights]'Write, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership')) -ne 0 }
    Assert ("$($writers.IdentityReference.Value | Sort-Object -Unique)" -eq 'S-1-5-18 S-1-5-32-544') 'only SYSTEM and Administrators can write'
}
$task = Full-Access-Task
Assert ($task.Actions[0].Execute -eq $copy -and $task.Actions[0].Arguments -eq '--elevated') "the task starts the protected copy: $($task.Actions[0].Execute)"
Assert ("$($task.Principal.RunLevel)" -eq 'Highest' -and -not $task.Triggers) 'highest rights, on demand only'
$service = New-Object -ComObject Schedule.Service
$service.Connect()
$sddl = $service.GetFolder('\KRATOS').GetTask('FullAccess').GetSecurityDescriptor(5)
$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
Write-Host "  task rights $sddl"
# By number: the text form writes well-known accounts as letters (the runner's own account is "LA").
$rights = [System.Security.AccessControl.RawSecurityDescriptor]::new($sddl)
$allowed = @($rights.DiscretionaryAcl | Where-Object { "$($_.AceType)" -like 'AccessAllowed*' })
$look = 0x1200a9 # read and start
Assert ($rights.Owner.Value -eq 'S-1-5-32-544') 'Administrators own the task'
Assert (@($allowed | Where-Object { $_.SecurityIdentifier.Value -eq $sid -and ($_.AccessMask -band $look) -eq $look }).Count -gt 0) 'the account may look at the task and start it'
$others = @($allowed | Where-Object { $_.SecurityIdentifier.Value -notin 'S-1-5-18', 'S-1-5-32-544' -and ($_.AccessMask -band (-bnot $look)) -ne 0 })
Assert ($rights.DiscretionaryAcl -and $others.Count -eq 0) "nobody else controls it $($others.SecurityIdentifier.Value -join ', ')"
Assert ((Full-Access 'status').Out -match '^full access: on') 'on'

Write-Host '== what a program with normal rights can do with it'
$before = Hash $copy
$system = Join-Path $env:SystemRoot 'System32'
Assert ((Run $exe "--normal-rights cmd.exe /D /C copy /Y `"$system\cmd.exe`" `"$copy`"").Code -ne 0) 'it cannot overwrite the copy'
Assert ((Run $exe "--normal-rights cmd.exe /D /C ren `"$vault`" moved").Code -ne 0) 'it cannot move the folder away'
Assert ((Run $exe "--normal-rights cmd.exe /D /C echo x> `"$vault\dwmapi.dll`"").Code -ne 0) 'it cannot add a DLL'
Assert ((Run $exe '--normal-rights schtasks.exe /Create /F /TN KRATOS\FullAccess /TR cmd.exe /SC ONCE /ST 00:00').Code -ne 0) 'it cannot replace the task'
Assert ((Run $exe '--normal-rights schtasks.exe /Delete /F /TN KRATOS\FullAccess').Code -ne 0) 'it cannot delete the task'
$task = Full-Access-Task
Assert ((Hash $copy) -eq $before -and $task -and $task.Actions[0].Execute -eq $copy) 'copy and task are unchanged'
Assert ((Run $exe "--normal-rights `"$exe`" full-access status").Out -match '^full access: on \(this process not elevated\)') 'a normal KRATOS trusts what it finds'

Write-Host '== a normal launch hands over to the protected copy'
$launch = Run $exe "--normal-rights `"$exe`" run --minimized"
$elevated = $null
for ($i = 0; $i -lt 60 -and -not $elevated; $i++) {
    Start-Sleep -Milliseconds 250
    $elevated = Get-Process kratos -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $copy } | Select-Object -First 1
}
Assert ($launch.Code -eq 0) "the normal launch ends: $($launch.Code) $($launch.Err)"
if ($elevated) {
    Write-Host "  ok: the protected copy runs (pid $($elevated.Id))"
    # A double-click while it runs must not start a second, normal KRATOS beside it.
    $second = Run $exe "--normal-rights `"$exe`" run --minimized"
    Assert ($second.Code -eq 0) "a second launch ends: $($second.Code) $($second.Err)"
    Assert (@(Installed-Processes).Count -eq 0) 'no normal KRATOS runs beside the elevated one'
    $elevated | Stop-Process -Force
    $elevated.WaitForExit(10000) | Out-Null
} else {
    $last = $service.GetFolder('\KRATOS').GetTask('FullAccess')
    Write-Host "::warning::the protected copy was not seen running (task state $($last.State), last result 0x$('{0:X}' -f $last.LastTaskResult)): interactive tasks may not run on this runner"
}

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

Write-Host '== full access after an update'
$status = (Full-Access 'status').Out
Assert ($status -match 'full access: paused' -and $status -match 'was updated') "paused until the new version is approved: $status"
Assert ((Hash $copy) -eq $before) 'the update did not touch the approved copy'
Assert ((Full-Access 'on').Code -eq 0) 'approved again'
Assert ((Hash $copy) -eq (Hash $exe)) 'the copy is the new version now'
Assert ((Full-Access 'status').Out -match '^full access: on') 'on again'
Assert ((Full-Access 'off').Code -eq 0) 'switched off'
Assert (-not (Full-Access-Task) -and -not (Test-Path $vault)) 'task and folder are gone'

Write-Host '== the entry of an older version'
# Versions up to 0.2.5 had the task start the installed kratos.exe, which the user can replace.
$action = New-ScheduledTaskAction -Execute $exe -Argument '--elevated'
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Highest
Register-ScheduledTask -TaskPath '\KRATOS\' -TaskName 'FullAccess' -Action $action -Principal $principal -Force | Out-Null
$status = (Full-Access 'status').Out
Assert ($status -match 'full access: paused' -and $status -match 'older version') "recognised: $status"
Assert ((Run $exe '--elevated').Code -eq 0) 'started by that task, KRATOS ends at once'
Assert (-not (Full-Access-Task)) 'and removes the entry instead of running as administrator'

Write-Host '== uninstall (while running, with full access on)'
Assert ((Full-Access 'on').Code -eq 0) 'full access on'
Uninstall 'uninstall.log'
$left = if (Test-Path $app) { (Get-ChildItem -Recurse -Force $app | ForEach-Object FullName) -join ', ' } else { '' }
Assert (-not (Test-Path $app)) "install folder removed $left"
Assert (-not (Test-Path $arpKey)) 'Apps list entry removed'
Assert (-not (Test-Path $startMenu)) 'Start menu shortcut removed'
Assert (-not (Test-Path $desktop)) 'desktop shortcut removed'
Assert ($null -eq (Get-ItemProperty $runKey -ErrorAction SilentlyContinue).Kratos) 'Run entry removed'
Assert ($null -eq (Full-Access-Task)) 'full access task removed'
Assert (-not (Test-Path $vault)) 'protected copy removed'
Assert (@(Installed-Processes).Count -eq 0) 'no process left'
Assert ((Test-Path $sentinel) -and (Test-Path (Join-Path $trash '1766480000000-letter.txt'))) "user data kept: $data"

Write-Host '== uninstall together with the data'
Assert ((Invoke-Setup $Upgrade 'reinstall.log' @('/TASKS="startup"')) -eq 0) 'installed again'
Assert ((Get-ItemProperty $runKey).Kratos -eq "`"$exe`" --startup") 'Run entry written again'
Assert ((Invoke-Setup $Upgrade 'untick.log' @('/TASKS="desktopicon"')) -eq 0) 'installed over it without "Start KRATOS when I sign in"'
Assert ($null -eq (Get-ItemProperty $runKey).Kratos) 'taking the tick away removes the Run entry'
Uninstall 'uninstall-data.log' @('/DELETEDATA')
$deadline = (Get-Date).AddSeconds(30)
while ((Test-Path $data) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
$left = if (Test-Path $data) { (Get-ChildItem -Recurse -Force $data | ForEach-Object FullName) -join ', ' } else { '' }
Assert (-not (Test-Path $data)) "KRATOS data removed $left"
$rescued = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Files deleted with KRATOS'
Assert ((Get-Content (Join-Path $rescued '1766480000000-letter.txt') -ErrorAction SilentlyContinue) -eq 'dear reader') 'files deleted with KRATOS were moved to the desktop, not destroyed'
if ($failed.Count) { throw "installer test: $($failed.Count) failed: $($failed -join '; ')" }
Write-Host 'installer: install, upgrade and uninstall passed'
exit 0
