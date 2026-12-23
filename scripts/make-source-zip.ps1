<#
.SYNOPSIS
    Zips the committed source (git archive): no build output, no local files, no secrets.

.DESCRIPTION
    Only files tracked in the given commit are included. Key, certificate, database and
    configuration files are excluded even if someone committed one, and the finished zip is
    checked again before the script reports success. Works in Windows PowerShell 5.1 and 7.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\make-source-zip.ps1
#>
[CmdletBinding()]
param(
    [string]$Ref = 'HEAD',
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

$cargo = (git -C $root show "${Ref}:Cargo.toml") -join "`n"
if ($LASTEXITCODE -ne 0) { throw "cannot read Cargo.toml at $Ref" }
if ($cargo -notmatch '(?s)\[workspace\.package\][^\[]*?\bversion\s*=\s*"([^"]+)"') { throw 'no workspace version in Cargo.toml' }
$name = "kratos-$($Matches[1])-source"
$zip = Join-Path $OutDir "$name.zip"

$secretGlobs = '.env', '*.env', 'kratos.toml', '*.db', '*.db-*', '*.sqlite', '*.sqlite3', '*.pem', '*.key', '*.pfx', '*.p12', '*.jks', '*.keystore'
$exclude = $secretGlobs | ForEach-Object { ":(exclude,glob)**/$_" }
git -C $root archive --format=zip "--prefix=$name/" -o $zip $Ref -- . @exclude
if ($LASTEXITCODE -ne 0) { throw "git archive failed (exit $LASTEXITCODE)" }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
try {
    $entries = @($archive.Entries)
    $bad = foreach ($entry in $entries) {
        if ($entry.FullName -match '/(target|dist)/' -and $entry.FullName -notmatch '/src/') { $entry.FullName }
        foreach ($glob in $secretGlobs) { if ($entry.Name -and $entry.Name -like $glob) { $entry.FullName } }
    }
} finally { $archive.Dispose() }
if ($bad) {
    Remove-Item $zip -Force
    throw "refusing to ship these files: $($bad -join ', ')"
}
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("{0}: {1} files, {2:N2} MB, sha256 {3}" -f $zip, $entries.Count, ((Get-Item $zip).Length / 1MB), $hash)
