<#
.SYNOPSIS
    CI-only soak test: uses the real KRATOS HUD for a while and fails when it leaks.

.DESCRIPTION
    Starts `kratos.exe run` without API keys and repeats one cycle until -Minutes are over:
    open the HUD (Alt+Space, or a second launch), ask something the offline engine answers, flip
    a switch in Settings, now and then a hard stop with resume and an offscreen snapshot, close the HUD to
    the orb. Every action is checked for its effect, so a HUD that ignored the script cannot pass.

    Handles, GDI and USER objects, threads, private bytes and CPU of the HUD process are sampled
    twice per cycle: once with the HUD open, once as the orb. The two phases are judged
    separately. After the warm-up each series is cut into quarters; a metric fails when the
    quarter medians never go down and the last is above the first by more than the metric's
    allowance (steady growth), or by more than four allowances whatever the shape.

    It types into the foreground window and opens the HUD, so it refuses to run outside GitHub
    Actions. -SelfTest only checks the judge on made-up series and runs anywhere.

.EXAMPLE
    ./scripts/soak.ps1 -Exe dist/kratos.exe -Com dist/kratos.com -Minutes 20 -Out soak
#>
[CmdletBinding()]
param(
    [string]$Exe,
    [string]$Com,
    [double]$Minutes = 20,
    [double]$WarmupMinutes = 5,
    [int]$CycleSeconds = 40,
    [string]$Out = 'soak',
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'

# Growth allowed between the first and the last quarter after the warm-up.
$allowance = [ordered]@{ handles = 15; gdi = 6; user = 6; threads = 3; private_mb = 10 }

function Get-Median([double[]]$values) {
    $sorted = @($values | Sort-Object)
    $middle = [math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { return [double]$sorted[$middle] }
    return ($sorted[$middle - 1] + $sorted[$middle]) / 2
}

# Quarter medians of a series and whether it grew.
function Test-Growth([double[]]$values, [double]$allowed) {
    if ($values.Count -lt 8) { throw "only $($values.Count) samples after the warm-up: too few to judge" }
    $medians = foreach ($q in 0..3) {
        $from = [math]::Floor($values.Count * $q / 4)
        $to = [math]::Floor($values.Count * ($q + 1) / 4) - 1
        Get-Median $values[$from..$to]
    }
    $growth = $medians[3] - $medians[0]
    $steady = $medians[1] -ge $medians[0] -and $medians[2] -ge $medians[1] -and $medians[3] -ge $medians[2]
    [pscustomobject]@{
        Medians = $medians
        Growth  = [math]::Round($growth, 2)
        Failed  = ($steady -and $growth -gt $allowed) -or $growth -gt 4 * $allowed
    }
}

if ($SelfTest) {
    $noise = 0, 3, -2, 1, -3, 2, 0, -1
    $cases = @(
        @{ Name = 'flat with noise'; Fail = $false; Series = 0..23 | ForEach-Object { 500 + $noise[$_ % 8] } }
        @{ Name = 'one handle per cycle'; Fail = $true; Series = 0..23 | ForEach-Object { 500 + $_ + $noise[$_ % 8] / 3 } }
        @{ Name = 'one late step inside the allowance'; Fail = $false; Series = 0..23 | ForEach-Object { if ($_ -lt 15) { 500 } else { 510 } } }
        @{ Name = 'going down'; Fail = $false; Series = 0..23 | ForEach-Object { 500 - $_ } }
        @{ Name = 'a jump far over the allowance, with a dip'; Fail = $true; Series = 0..23 | ForEach-Object { if ($_ -lt 6) { 500 } elseif ($_ -lt 12) { 490 } else { 600 } } }
    )
    foreach ($case in $cases) {
        $result = Test-Growth ([double[]]$case.Series) 15
        if ($result.Failed -ne $case.Fail) { throw "self-test '$($case.Name)': failed=$($result.Failed), medians $($result.Medians -join ' ')" }
        Write-Host "  ok: $($case.Name) (growth $($result.Growth))"
    }
    exit 0
}

if ($env:GITHUB_ACTIONS -ne 'true') { throw 'the soak test types into the foreground window; run it on a CI runner only' }
$Exe = (Resolve-Path $Exe).Path
$Com = (Resolve-Path $Com).Path
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class Soak
{
    [StructLayout(LayoutKind.Sequential)]
    private struct KeyInput { public ushort Vk; public ushort Scan; public uint Flags; public uint Time; public IntPtr Extra; }
    // INPUT on x64: the union starts at 8 and is as large as MOUSEINPUT (32 bytes).
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    private struct Input { [FieldOffset(0)] public uint Type; [FieldOffset(8)] public KeyInput Key; }

    [DllImport("user32.dll", SetLastError = true)] private static extern uint SendInput(uint count, Input[] inputs, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr FindWindowW(string cls, string title);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool PostMessageW(IntPtr window, uint message, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern uint GetGuiResources(IntPtr process, uint kind);

    private static void Send(ushort vk, ushort scan, uint flags)
    {
        var input = new Input[1];
        input[0].Type = 1;
        input[0].Key.Vk = vk;
        input[0].Key.Scan = scan;
        input[0].Key.Flags = flags;
        if (SendInput(1, input, Marshal.SizeOf(typeof(Input))) != 1)
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
    }
    public static void Down(int vk) { Send((ushort)vk, 0, 0); }
    public static void Up(int vk) { Send((ushort)vk, 0, 2); }
    public static void Character(char c) { Send(0, c, 4); Send(0, c, 4 | 2); }
    public static IntPtr Hud() { return FindWindowW("KratosHud", null); }
    public static bool Visible() { IntPtr w = Hud(); return w != IntPtr.Zero && IsWindowVisible(w); }
    public static bool Front() { IntPtr w = Hud(); return w != IntPtr.Zero && GetForegroundWindow() == w; }
    public static bool Close() { return PostMessageW(Hud(), 0x0010, IntPtr.Zero, IntPtr.Zero); }
    public static uint Gui(IntPtr process, uint kind) { return GetGuiResources(process, kind); }
}
'@

$vk = @{ Ctrl = 0x11; Alt = 0x12; Space = 0x20; Enter = 0x0D; Escape = 0x1B; Q = 0x51 }
function Send-Key([int]$key, [int]$with = 0) {
    if ($with) { [Soak]::Down($with) }
    [Soak]::Down($key); Start-Sleep -Milliseconds 40; [Soak]::Up($key)
    if ($with) { [Soak]::Up($with) }
}
function Send-Line([string]$text) {
    foreach ($c in $text.ToCharArray()) { [Soak]::Character($c); Start-Sleep -Milliseconds 15 }
    Send-Key $vk.Enter
}
function Wait-For([scriptblock]$condition, [double]$seconds = 10) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) { if (& $condition) { return $true }; Start-Sleep -Milliseconds 100 }
    return $false
}

# The part of the screen above and left of the orb's corner. A HUD that draws moves there all the time.
function Get-Picture {
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = [System.Drawing.Bitmap]::new([int]($screen.Width * 0.7), [int]($screen.Height * 0.7))
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $stream = [System.IO.MemoryStream]::new()
    try {
        $graphics.CopyFromScreen(0, 0, 0, 0, $bitmap.Size)
        $bitmap.Save($stream, [System.Drawing.Imaging.ImageFormat]::Bmp)
        return [BitConverter]::ToString([System.Security.Cryptography.SHA256]::Create().ComputeHash($stream.ToArray()))
    } finally { $stream.Dispose(); $graphics.Dispose(); $bitmap.Dispose() }
}
function Save-Screen([string]$name) {
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = [System.Drawing.Bitmap]::new($screen.Width, $screen.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try { $graphics.CopyFromScreen(0, 0, 0, 0, $bitmap.Size); $bitmap.Save((Join-Path $Out "$name.png")) }
    finally { $graphics.Dispose(); $bitmap.Dispose() }
}
function Test-HardStop {
    $handle = $null
    if (-not [System.Threading.EventWaitHandle]::TryOpenExisting('Local\KratosHardStop', [ref]$handle)) { return $false }
    try { return $handle.WaitOne(0) } finally { $handle.Dispose() }
}

# Typed questions the HUD has answered so far, by its own log.
function Get-AnswerCount {
    $count = 0
    foreach ($log in Get-ChildItem (Join-Path $data 'logs') -Filter 'kratos*.log' -ErrorAction SilentlyContinue) {
        $stream = [System.IO.File]::Open($log.FullName, 'Open', 'Read', 'ReadWrite, Delete')
        $reader = [System.IO.StreamReader]::new($stream)
        try { $count += [regex]::Matches($reader.ReadToEnd(), "latency: typed 'what time is it'.*done").Count }
        finally { $reader.Dispose() }
    }
    return $count
}

# A crashed HUD keeps its process while the crash message is on screen, so look for the report too.
function Test-Ended { $hud.HasExited -or (Test-Path (Join-Path $data 'logs\crash-*.log')) }

# A second launch only brings the running HUD to the front and ends.
function Start-SecondLaunch {
    $second = Start-Process -FilePath $Exe -ArgumentList 'run' -PassThru
    if (-not $second.WaitForExit(20000)) { $second.Kill(); $problems.Add("cycle ${cycle}: the second launch did not exit") }
}

$samples = [System.Collections.Generic.List[object]]::new()
$actions = [System.Collections.Generic.List[object]]::new()
$clock = [System.Diagnostics.Stopwatch]::StartNew()
function Add-Action([int]$cycle, [string]$action, [bool]$worked) {
    $row = [pscustomobject]@{ seconds = [int]$clock.Elapsed.TotalSeconds; cycle = $cycle; action = $action; worked = $worked }
    $actions.Add($row)
    $row | Export-Csv -Append -NoTypeInformation -Path (Join-Path $Out 'actions.csv')
    if (-not $worked) { Write-Host "  cycle ${cycle}: '$action' had no effect" }
}
$cpu = @{ Time = 0.0; At = 0.0 }
function Add-Sample([int]$cycle, [string]$phase) {
    $hud.Refresh()
    $used = $hud.TotalProcessorTime.TotalSeconds
    $at = $clock.Elapsed.TotalSeconds
    $row = [pscustomobject]@{
        seconds    = [int]$at
        cycle      = $cycle
        phase      = $phase
        handles    = $hud.HandleCount
        gdi        = [Soak]::Gui($hud.Handle, 0)
        user       = [Soak]::Gui($hud.Handle, 1)
        threads    = $hud.Threads.Count
        private_mb = [math]::Round($hud.PrivateMemorySize64 / 1MB, 1)
        working_mb = [math]::Round($hud.WorkingSet64 / 1MB, 1)
        # Percent of one core since the last sample. The runner renders in software: information only.
        cpu_pct    = [math]::Round(100 * ($used - $cpu.Time) / ($at - $cpu.At), 1)
    }
    $cpu.Time = $used; $cpu.At = $at
    $samples.Add($row)
    $row | Export-Csv -Append -NoTypeInformation -Path (Join-Path $Out 'samples.csv')
    Write-Host ('{0,5} s  {1,-3} handles {2}  gdi {3}  user {4}  threads {5}  private {6} MB  cpu {7} %' -f $row.seconds, $phase,
        $row.handles, $row.gdi, $row.user, $row.threads, $row.private_mb, $row.cpu_pct)
}

$data = Join-Path $env:APPDATA 'Kratos'
$env:KRATOS_CONFIG = Join-Path $Out 'kratos.toml'
& $Com config init | Out-Null
if ($LASTEXITCODE -ne 0) { throw "kratos config init failed (exit $LASTEXITCODE)" }
# The HUD hides itself from screen capture by default; the drawing check has to see it.
$toml = [System.IO.File]::ReadAllText($env:KRATOS_CONFIG)
$open = $toml -replace '(?m)^excluded_from_capture = true', 'excluded_from_capture = false'
if ($open -ceq $toml) { throw 'kratos.toml has no excluded_from_capture = true to switch off' }
[System.IO.File]::WriteAllText($env:KRATOS_CONFIG, $open)

$problems = [System.Collections.Generic.List[string]]::new()
$hud = Start-Process -FilePath $Exe -ArgumentList 'run' -PassThru
$null = $hud.Handle # keeps the exit code readable
try {
    if (-not (Wait-For { [Soak]::Visible() -or (Test-Ended) } 60) -or (Test-Ended)) { throw 'the HUD did not open: nothing was tested (see logs/ in the artifact)' }
    Start-Sleep -Seconds 10
    Save-Screen 'start'

    $cycle = 0
    while ($clock.Elapsed.TotalMinutes -lt $Minutes) {
        $cycle++
        $end = $clock.Elapsed.TotalSeconds + $CycleSeconds

        if ($cycle -gt 1) {
            $way = if ($cycle % 2) { 'second launch' } else { 'Alt+Space' }
            if ($cycle % 2) {
                Start-SecondLaunch
            } else { Send-Key $vk.Space $vk.Alt }
            Add-Action $cycle "open: $way" (Wait-For { [Soak]::Front() })
            Start-Sleep -Seconds 2
            $before = Get-Picture
            Add-Action $cycle "draws after: $way" (Wait-For { (Get-Picture) -ne $before } 5)
            if ($cycle -le 3) { Save-Screen "cycle$cycle-open" }
            if ($cycle -eq 3) {
                # Before anything is typed: a typed 'settings' would summon the HUD and hide a broken close.
                [void][Soak]::Close()
                Add-Action $cycle 'close right after a second launch' (Wait-For { -not [Soak]::Visible() })
                Start-SecondLaunch
                Add-Action $cycle "open: $way" (Wait-For { [Soak]::Front() })
                Start-Sleep -Seconds 1
            }
        }

        $answered = Get-AnswerCount
        Send-Line 'what time is it'
        Add-Action $cycle 'ask' (Wait-For { (Get-AnswerCount) -gt $answered })
        Start-Sleep -Seconds 2

        # A save that changes nothing does not touch the file, so flip a switch that does nothing in
        # this session: the search finds its row, the first Enter goes there, the second flips it.
        $saved = (Get-Item $env:KRATOS_CONFIG).LastWriteTimeUtc
        Send-Line 'settings'
        Start-Sleep -Seconds 2
        Send-Line 'greet me on start'
        Start-Sleep -Milliseconds 500
        if ($cycle -le 2) { Save-Screen "cycle$cycle-settings" }
        Send-Key $vk.Enter
        Add-Action $cycle 'save settings' (Wait-For { (Get-Item $env:KRATOS_CONFIG).LastWriteTimeUtc -ne $saved })
        Start-Sleep -Seconds 1
        Send-Key $vk.Escape

        if ($cycle % 3 -eq 0) {
            Start-Sleep -Seconds 1
            Send-Line 'halt'
            Add-Action $cycle 'hard stop' (Wait-For { Test-HardStop })
            Start-Sleep -Seconds 1
            if ($cycle -eq 3) { Save-Screen 'cycle3-halted' }
            # In the HUD: `kratos.com resume` only clears the shared latch, the HUD itself would stay
            # halted and the rest of the session would test a HUD that does nothing.
            Send-Line 'resume'
            Add-Action $cycle 'resume' (Wait-For { -not (Test-HardStop) })
            Start-Sleep -Seconds 1
            if ($cycle -eq 3) { Save-Screen 'cycle3-resumed' }
        }
        Start-Sleep -Seconds 2
        if (Test-Ended) { break }
        Add-Sample $cycle 'hud'

        if ($cycle % 4 -eq 0) {
            $png = Join-Path $Out 'snapshot.png'
            Remove-Item $png -ErrorAction SilentlyContinue
            & $Com snapshot --out $png --width 1280 --height 720 | Out-Null
            Add-Action $cycle 'snapshot' ($LASTEXITCODE -eq 0 -and (Test-Path $png))
        }

        [void][Soak]::Close()
        Add-Action $cycle 'close to the orb' (Wait-For { -not [Soak]::Visible() })
        $left = $end - $clock.Elapsed.TotalSeconds
        Start-Sleep -Seconds ([math]::Max(5, $left))
        if (Test-Ended) { break }
        Add-Sample $cycle 'orb'
    }

    if (Test-Ended) {
        $problems.Add("KRATOS ended by itself in cycle $cycle")
    } else {
        Send-Key $vk.Space $vk.Alt
        [void](Wait-For { [Soak]::Front() })
        Start-Sleep -Seconds 1
        Save-Screen 'end'
        Send-Key $vk.Q $vk.Ctrl
        if (-not $hud.WaitForExit(20000)) { $problems.Add('Ctrl+Q did not end KRATOS within 20 s') }
        elseif ($hud.ExitCode -ne 0) { $problems.Add("KRATOS exited with $($hud.ExitCode) after Ctrl+Q") }
    }
} finally {
    if (-not $hud.HasExited) { $hud.Kill(); $hud.WaitForExit() }
    & $Com cursor restore | Out-Null
    Get-ChildItem (Join-Path $data 'logs') -Filter 'crash-*.log' -ErrorAction SilentlyContinue |
        ForEach-Object { Write-Host "$($_.Name):"; Get-Content $_.FullName -TotalCount 40 | Write-Host }
    if (Test-Path (Join-Path $data 'logs')) { Copy-Item -Recurse -Force (Join-Path $data 'logs') (Join-Path $Out 'logs') }
}

$crashes = @(Get-ChildItem (Join-Path $Out 'logs') -Filter 'crash-*.log' -ErrorAction SilentlyContinue)
if ($crashes.Count) { $problems.Add("crash reports: $($crashes.Name -join ', ')") }

$report = [System.Collections.Generic.List[string]]::new()
$report.Add("### Soak: $cycle cycles in $([int]$clock.Elapsed.TotalMinutes) min")
$report.Add('')
$report.Add('| Action | Worked |')
$report.Add('| --- | --- |')
foreach ($group in $actions | Group-Object action) {
    $worked = @($group.Group | Where-Object worked).Count
    $report.Add("| $($group.Name) | $worked of $($group.Count) |")
    # A slow runner may miss one; an action that mostly fails was not tested.
    if ($worked -lt 0.8 * $group.Count) { $problems.Add("'$($group.Name)' worked only $worked of $($group.Count) times") }
}
$report.Add('')
$report.Add('| Phase | Metric | Start | Q1 | Q2 | Q3 | Q4 | Growth | Allowed | |')
$report.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($phase in 'hud', 'orb') {
    $all = @($samples | Where-Object phase -eq $phase)
    $kept = @($all | Where-Object { $_.seconds -ge 60 * $WarmupMinutes })
    if ($kept.Count -lt 8) { $problems.Add("only $($kept.Count) '$phase' samples after the warm-up: growth not judged"); continue }
    foreach ($metric in $allowance.Keys) {
        $result = Test-Growth ([double[]]$kept.$metric) $allowance[$metric]
        $verdict = if ($result.Failed) { '**grows**' } else { 'ok' }
        $report.Add("| $phase | $metric | $($all[0].$metric) | $($result.Medians -join ' | ') | $($result.Growth) | $($allowance[$metric]) | $verdict |")
        if ($result.Failed) { $problems.Add("$metric grows ($phase): quarter medians $($result.Medians -join ', '), allowed +$($allowance[$metric])") }
    }
}
$report.Add('')
if ($problems.Count) { foreach ($problem in $problems) { $report.Add("- FAIL: $problem") } } else { $report.Add('No growth.') }
$report | Set-Content -Encoding utf8 (Join-Path $Out 'report.md')
$report | ForEach-Object { Write-Host $_ }
if ($env:GITHUB_STEP_SUMMARY) { $report | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY }
if ($problems.Count) { throw "soak failed: $($problems -join '; ')" }
exit 0
