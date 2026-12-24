<#
.SYNOPSIS
    Writes THIRD-PARTY-NOTICES.txt: the licences of everything compiled into the Windows binaries.

.DESCRIPTION
    Walks the normal (not dev, not build) dependencies of kratos-app and kratos-console for
    x86_64-pc-windows-msvc with `cargo metadata`, collects the licence and notice files each
    crate ships, prints identical texts once, and appends the embedded font licence. A crate that
    ships no licence file gets the standard text of the licence it declares; the script stops when it
    has none for it. The Rust standard library is not in the metadata and is added by hand.
#>
[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$Out)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $raw = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed (exit $LASTEXITCODE)" }
} finally { Pop-Location }
$meta = ($raw -join "`n") | ConvertFrom-Json

$packages = @{}
foreach ($p in $meta.packages) { $packages[$p.id] = $p }
$nodes = @{}
foreach ($n in $meta.resolve.nodes) { $nodes[$n.id] = $n }

$queue = [System.Collections.Generic.Queue[string]]::new()
$meta.packages | Where-Object { $_.name -in 'kratos-app', 'kratos-console' } | ForEach-Object { $queue.Enqueue($_.id) }
$seen = [System.Collections.Generic.HashSet[string]]::new()
while ($queue.Count) {
    $id = $queue.Dequeue()
    if (-not $seen.Add($id)) { continue }
    foreach ($dep in $nodes[$id].deps) {
        # kind is null for a normal dependency
        if ($dep.dep_kinds | Where-Object { -not $_.kind }) { $queue.Enqueue($dep.pkg) }
    }
}

$mit = @'
MIT License

Copyright (c) {0}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES
OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
'@ -replace "`r`n", "`n"

$crates = @($seen | ForEach-Object { $packages[$_] } | Where-Object { $_.source } | Sort-Object name, version)
$texts = [ordered]@{}
$bare = [System.Collections.Generic.List[object]]::new()
$list = foreach ($c in $crates) {
    $label = "$($c.name) $($c.version)"
    $license = if ($c.license) { $c.license } else { "see $($c.license_file)" }
    $files = Get-ChildItem -File (Split-Path -Parent $c.manifest_path) | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' } | Sort-Object Name
    if (-not $files) { $bare.Add($c) }
    foreach ($f in $files) {
        $text = (Get-Content -Raw -Encoding utf8 $f.FullName) -replace "`r`n", "`n"
        if (-not $text) { continue }
        $key = $text.Trim()
        if (-not $texts.Contains($key)) { $texts[$key] = [System.Collections.Generic.List[string]]::new() }
        $texts[$key].Add("$label ($($f.Name))")
    }
    "  $label  |  $license  |  $($c.repository)"
}

$rust = (rustc --version) -join ''
if ($LASTEXITCODE -ne 0) { throw "rustc --version failed (exit $LASTEXITCODE)" }
$list = @($list) + "  Rust standard library ($rust)  |  MIT OR Apache-2.0  |  https://github.com/rust-lang/rust"

# Standard texts for what ships none. MIT where the crate offers it, or else Apache-2.0.
$apache = $texts.Keys | Where-Object { $_ -match '^Apache License\s+Version 2\.0, January 2004' -and $_ -match 'END OF TERMS AND CONDITIONS' } | Select-Object -First 1
$texts[($mit -f 'The Rust Project Contributors')] = [System.Collections.Generic.List[string]]@("Rust standard library ($rust)")
foreach ($c in $bare) {
    $label = "$($c.name) $($c.version) (ships no licence file; it declares $($c.license))"
    if ($c.license -match '(^|[\s(/])MIT($|[\s)/])') {
        $holder = if ($c.authors) { ($c.authors -replace '\s*<[^>]*>') -join ', ' } else { "the $($c.name) authors" }
        $key = $mit -f $holder
    } elseif ($c.license -match 'Apache-2\.0' -and $apache) {
        $key = $apache
    } else {
        throw "$($c.name) $($c.version) ships no licence file and there is no standard text here for '$($c.license)'"
    }
    if (-not $texts.Contains($key)) { $texts[$key] = [System.Collections.Generic.List[string]]::new() }
    $texts[$key].Add($label)
}

$rule = '-' * 78
$doc = [System.Text.StringBuilder]::new()
[void]$doc.Append("KRATOS third-party notices`n`nThe KRATOS Windows binaries include the following open-source software.`n`n")
[void]$doc.Append(($list -join "`n") + "`n`nSQLite (bundled through libsqlite3-sys) is in the public domain.`n")
foreach ($entry in $texts.GetEnumerator()) {
    [void]$doc.Append("`n$rule`n" + ($entry.Value -join "`n") + "`n$rule`n`n" + $entry.Key + "`n")
}
$fonts = Join-Path $root 'crates/kratos-app/assets/fonts'
[void]$doc.Append("`n$rule`nEmbedded fonts: Chakra Petch, Inter, JetBrains Mono (SIL Open Font License 1.1)`n$rule`n`n")
[void]$doc.Append(((Get-Content -Raw -Encoding utf8 (Join-Path $fonts 'OFL.txt')) -replace "`r`n", "`n"))

$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
[System.IO.File]::WriteAllText($target, $doc.ToString())
Write-Host ("third-party notices: {0} crates, {1} licence texts, {2:N0} KB" -f $crates.Count, $texts.Count, ((Get-Item $target).Length / 1KB))
