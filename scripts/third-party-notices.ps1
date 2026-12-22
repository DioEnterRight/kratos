<#
.SYNOPSIS
    Writes THIRD-PARTY-NOTICES.txt: the licences of everything compiled into the Windows binaries.

.DESCRIPTION
    Walks the normal (not dev, not build) dependencies of kratos-app and kratos-console for
    x86_64-pc-windows-msvc with `cargo metadata`, collects the licence and notice files each
    crate ships, prints identical texts once, and appends the embedded font licence.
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

$crates = @($seen | ForEach-Object { $packages[$_] } | Where-Object { $_.source } | Sort-Object name, version)
$texts = [ordered]@{}
$list = foreach ($c in $crates) {
    $label = "$($c.name) $($c.version)"
    $license = if ($c.license) { $c.license } else { "see $($c.license_file)" }
    $files = Get-ChildItem -File (Split-Path -Parent $c.manifest_path) | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' } | Sort-Object Name
    foreach ($f in $files) {
        $text = (Get-Content -Raw -Encoding utf8 $f.FullName) -replace "`r`n", "`n"
        if (-not $text) { continue }
        $key = $text.Trim()
        if (-not $texts.Contains($key)) { $texts[$key] = [System.Collections.Generic.List[string]]::new() }
        $texts[$key].Add("$label ($($f.Name))")
    }
    "  $label  |  $license  |  $($c.repository)"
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
