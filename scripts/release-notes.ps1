<#
.SYNOPSIS
    Version guard and release notes for a KRATOS release.

.DESCRIPTION
    Reads the workspace version from Cargo.toml. With -Tag it fails unless the tag is exactly
    v<version> and CHANGELOG.md has a non-empty section for that version. Writes that section,
    followed by packaging\windows\verify-download.md, to -Out and prints the version.

.EXAMPLE
    ./scripts/release-notes.ps1 -Tag v0.2.5 -Out dist/release-notes.md
#>
[CmdletBinding()]
param(
    [string]$Tag = '',
    [Parameter(Mandatory = $true)][string]$Out
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$cargo = Get-Content -Raw -Encoding utf8 (Join-Path $root 'Cargo.toml')
if ($cargo -notmatch '(?s)\[workspace\.package\][^\[]*?\bversion\s*=\s*"([^"]+)"') { throw 'no [workspace.package] version in Cargo.toml' }
$version = $Matches[1]
if ($Tag -and $Tag -cne "v$version") { throw "tag '$Tag' does not match the Cargo version ${version} (expected 'v$version'); not releasing" }

# Headings look like "## 0.2.5 — date" or "## [0.2.3] — date".
$heading = '^##\s+\[?' + [regex]::Escape($version) + '\]?(\s|$)'
$section = [System.Collections.Generic.List[string]]::new()
$inside = $false
foreach ($line in Get-Content -Encoding utf8 (Join-Path $root 'CHANGELOG.md')) {
    if ($line -match '^##\s') {
        if ($inside) { break }
        $inside = $line -match $heading
        continue
    }
    if ($inside) { $section.Add($line) }
}
$body = ($section -join "`n").Trim()
if (-not $body) {
    if ($Tag) { throw "CHANGELOG.md has no notes for $version; not releasing" }
    Write-Host "::warning::CHANGELOG.md has no section for $version yet"
    $body = "KRATOS $version"
}

$footer = (Get-Content -Raw -Encoding utf8 (Join-Path $root 'packaging/windows/verify-download.md')).Trim()
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
[System.IO.File]::WriteAllText($target, "$body`n`n$footer`n")
Write-Output $version
