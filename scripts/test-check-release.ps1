<#
.SYNOPSIS
    Tests check-release.ps1 with the binaries of this build and a stand-in for gh.

.PARAMETER Assets
    A folder with kratos-setup.exe, kratos.exe, kratos.com and THIRD-PARTY-NOTICES.txt.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Assets,
    [Parameter(Mandatory = $true)][string]$Version
)

$ErrorActionPreference = 'Stop'
$root = Join-Path ([System.IO.Path]::GetTempPath()) ('kratos-check-' + [System.IO.Path]::GetRandomFileName())

function New-Assets([string]$name, [switch]$Phones) {
    $folder = Join-Path $root $name
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
    foreach ($file in 'kratos-setup.exe', 'kratos.exe', 'kratos.com', 'THIRD-PARTY-NOTICES.txt') { Copy-Item (Join-Path $Assets $file) $folder }
    $sum = { param($file) '{0}  {1}' -f (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $file.Name }
    $lines = Get-ChildItem -File $folder | ForEach-Object { & $sum $_ }
    [System.IO.File]::WriteAllText((Join-Path $folder 'SHA256SUMS'), ($lines -join "`n") + "`n")
    if ($Phones) {
        foreach ($file in 'kratos-android-debugsigned.apk', 'kratos-ios-unsigned.ipa') {
            $path = Join-Path $folder $file
            [System.IO.File]::WriteAllText($path, "stand-in for $file")
            [System.IO.File]::WriteAllText("$path.sha256", (& $sum (Get-Item $path)) + "`n")
        }
    }
    return $folder
}

# The stand-in: serves $fakeAssets as the release and answers attestations with $fakeAttested.
$global:fakeAssets = ''
$global:fakeAttested = $true
function global:gh {
    $global:LASTEXITCODE = 0
    switch ("$($args[0]) $($args[1])") {
        'release view' {
            $list = @(Get-ChildItem -File $global:fakeAssets | ForEach-Object { @{ name = $_.Name; size = $_.Length } })
            @{ isDraft = $false; isPrerelease = $false; assets = $list } | ConvertTo-Json -Depth 4
        }
        'release download' { Copy-Item (Join-Path $global:fakeAssets '*') $args[[array]::IndexOf($args, '--dir') + 1] }
        'attestation verify' { if (-not $global:fakeAttested) { 'no attestations found'; $global:LASTEXITCODE = 1 } }
        default { throw "unexpected: gh $args" }
    }
}

function Test-Case([string]$name, [int]$code, [string]$says, [hashtable]$options) {
    $output = (& "$PSScriptRoot/check-release.ps1" @options | Out-String)
    $got = $LASTEXITCODE
    if ($got -ne $code -or $output -notmatch $says) { Write-Host $output; throw "${name}: exit $got (wanted $code), or the report does not say '$says'" }
    Write-Host "  ok: $name"
    return $output
}

try {
    $tag = "v$Version"
    $global:fakeAssets = New-Assets 'complete' -Phones
    Write-Host (Test-Case 'a complete release passes' 0 'PASSED\s' @{ Tag = $tag })
    [void](Test-Case 'a local folder passes and says what was not checked' 0 'attestation was not checked' @{ Tag = $tag; Folder = (New-Assets 'local') })

    $global:fakeAttested = $false
    [void](Test-Case 'without an attestation nothing is started' 1 'not started: a check above failed' @{ Tag = $tag })
    $global:fakeAttested = $true

    $global:fakeAssets = New-Assets 'without-phones'
    [void](Test-Case 'a release without the phone packages fails' 1 'FAIL\s+Android package\s+missing' @{ Tag = $tag })

    $damaged = New-Assets 'damaged' -Phones
    [System.IO.File]::AppendAllText((Join-Path $damaged 'kratos.exe'), 'x')
    $global:fakeAssets = $damaged
    [void](Test-Case 'a changed file fails and is not started' 1 '(?s)FAIL\s+checksum: kratos\.exe.*not started' @{ Tag = $tag })

    $global:fakeAssets = New-Assets 'other-version' -Phones
    [void](Test-Case 'the files of another version fail' 1 'FAIL\s+version inside kratos\.exe' @{ Tag = 'v999.0.0' })
} finally {
    Remove-Item function:global:gh
}
Write-Host 'check-release.ps1: all passed'
exit 0
