<#
.SYNOPSIS
    CI-only: opens the installer's first page in light and dark mode and saves screenshots.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Setup,
    [string]$OutDir = 'installer-shots'
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'run this on a CI runner only' }
$Setup = (Resolve-Path $Setup).Path
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
Add-Type -AssemblyName System.Drawing, System.Windows.Forms

$theme = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
if (-not (Test-Path $theme)) { New-Item -Path $theme -Force | Out-Null }
foreach ($mode in @{ Name = 'light'; Value = 1 }, @{ Name = 'dark'; Value = 0 }) {
    Set-ItemProperty -Path $theme -Name AppsUseLightTheme -Value $mode.Value -Type DWord
    $process = Start-Process -FilePath $Setup -ArgumentList '/SP-' -PassThru
    Start-Sleep -Seconds 6
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = [System.Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $bitmap.Save((Join-Path $OutDir "setup-$($mode.Name).png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose(); $bitmap.Dispose()
    # end the setup wizard and its temporary child process
    taskkill /F /T /PID $process.Id | Out-Null
    Write-Host "saved setup-$($mode.Name).png"
}
exit 0
