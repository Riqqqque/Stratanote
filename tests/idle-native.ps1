# Run after the machine/game check and node tests/native-fixtures.mjs.
# Use only the native builds with offscreen STRATANOTE_TEST_VAULT support.
# Example: powershell -File tests/idle-native.ps1 -Cases editor,split1000 -Repeats 2
param(
    [string]$Before = 'artifacts/native/Stratanote/Stratanote.exe',
    [string]$After = 'native/target/stage/Stratanote.exe',
    [ValidateSet('Both','Before','After')][string]$Builds = 'Both',
    [string]$Cases = 'editor,background,split,bench1000,bench10000',
    [ValidateRange(1,10)][int]$Repeats = 1,
    [ValidateRange(7,120)][int]$WarmupSeconds = 8,
    [ValidateRange(1,120)][int]$SampleSeconds = 10,
    [string]$Output = 'artifacts/lean/idle.csv',
    [switch]$TraceMemory,
    [switch]$Capture,
    [switch]$ResponseOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$fixtures = Join-Path $root 'artifacts/native/run'
$scenes = @($Cases.ToLowerInvariant().Split(',') | ForEach-Object { $_.Trim() })
foreach ($name in $scenes) {
    if ($name -notin 'editor','background','split','graph','editor1000','split1000','bench1000','bench10000','sharing','vault-sync','backup','paper-split','charcoal-split-back','settings','source') {
        throw "Unknown scene $name"
    }
}

function Confirm-PlainPath([string]$Path) {
    for ($p = $Path; $p; $p = Split-Path -Parent $p) {
        if ((Test-Path -LiteralPath $p) -and ((Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Refusing link at $p"
        }
    }
}

function Remove-TestProfile([string]$Path) {
    Confirm-PlainPath $Path
    # Remove only known files below our new GUID. Leave anything unexpected for inspection.
    $items = @(Get-ChildItem -LiteralPath $Path -Force)
    foreach ($item in $items) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link in $Path" }
        $transactionLock = (Split-Path -Leaf $Path) -eq 'transactions' -and $item.Name -match '^[0-9a-f]{16}\.lock$' -and $item.Length -eq 0
        if (!$item.PSIsContainer -and !$transactionLock -and $item.Name -notin 'desktop.lock','desktop.json','desktop.json.tmp','writer.lock','shared.lock') {
            throw "Unexpected profile data in $Path"
        }
    }
    foreach ($item in $items) {
        if ($item.PSIsContainer) { Remove-TestProfile $item.FullName }
        else { [IO.File]::Delete($item.FullName) }
    }
    [IO.Directory]::Delete($Path)
}

function Invoke-IdleCase([string]$Build, [string]$Name, [int]$Round) {
    $scene = $Name -replace '\d+$',''
    $focused = $Name -ne 'background'
    if (!$focused) { $scene = 'editor' }
    $notes = if ($Name -match '(\d+)$') { [int]$Matches[1] } else { 12 }
    $folder = if ($notes -eq 12) { 'Example' } else { "Bench$notes" }
    $vault = Join-Path $fixtures $folder
    Confirm-PlainPath $vault
    if (!(Test-Path -LiteralPath $vault -PathType Container)) { throw "Missing native-fixtures.mjs fixture $folder" }
    $scratch = Join-Path $fixtures ("idle-" + [guid]::NewGuid().ToString('N'))
    $app = $null
    [void](New-Item -Path $scratch -ItemType Directory -ErrorAction Stop)
    try {
        $env:TMP = $env:TEMP = $scratch
        $env:STRATANOTE_TEST_VAULT = $vault
        $env:STRATANOTE_SCENE = $scene
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $app = Start-Process -FilePath $binaries[$Build] -WindowStyle Hidden -PassThru
        $app.PriorityClass = 'BelowNormal'
        do {
            $app.Refresh()
            $title = $app.MainWindowTitle
            if ($app.HasExited -or $watch.Elapsed.TotalSeconds -gt 60) { throw "Startup failed $Build $Name $title" }
            if ($title -match '^Stratanote ready (\d+)\b') { break }
            Start-Sleep -Milliseconds 8
        } while ($true)
        $ready = $watch.ElapsedMilliseconds
        if ([int]$Matches[1] -ne $notes) { throw "Expected $notes notes, got $title" }
        $row = [ordered]@{
            Build = $Build; SHA256 = $hashes[$Build]; Scene = $Name; Focused = $focused
            Round = $Round; Notes = $notes; ReadyMs = $ready; InitialTitle = $title
            SampleAfterReadyMs = $null; ElapsedMs = $null; LogicalProcessors = [Environment]::ProcessorCount
            CpuMs = $null; Cycles = $null; UiCycles = $null; OneCorePct = $null; MachinePct = $null
            WorkingSetMiB = $null; PrivateMiB = $null
            SearchMedianMs = $null; SearchP95Ms = $null; GraphTwoFramesMs = $null; GraphSettledMs = $null
            Nodes = $null; Edges = $null; IndexAfterFirstMs = $null; WheelPaintMedianMs = $null; WheelPaintP95Ms = $null
        }
        if ($scene -eq 'bench') {
            do {
                Start-Sleep -Milliseconds 40
                $app.Refresh()
                $report = $app.MainWindowTitle
                if ($app.HasExited -or $watch.Elapsed.TotalSeconds -gt 150) { throw "Graph timed out $Build $Name $report" }
            } until ($report -match 'graph two frames/settled')
            if ($report -notmatch 'search median/p95 ([\d.]+)/([\d.]+) graph two frames/settled ([\d.]+)/([\d.]+) nodes/edges \((\d+), (\d+)\) index after first ([\d.]+)') {
                throw "Invalid benchmark result $report"
            }
            $row.SearchMedianMs = [double]$Matches[1]
            $row.SearchP95Ms = [double]$Matches[2]
            $row.GraphTwoFramesMs = [double]$Matches[3]
            $row.GraphSettledMs = [double]$Matches[4]
            $row.Nodes = [int]$Matches[5]
            $row.Edges = [int]$Matches[6]
            $row.IndexAfterFirstMs = [double]$Matches[7]
            if ($row.Nodes -ne $notes -or $row.Edges -ne (3 * $notes)) { throw "Incorrect graph $report" }
        }
        [NativeProbe]::SimulateFocus($app.Id, $focused)
        if (!$ResponseOnly) {
            # Wait AFTER the benchmark, including indexing and layout, and after simulated focus.
            if ($TraceMemory) {
                $trace = [IO.Path]::ChangeExtension($Output, "$Build-$Name-$Round.memory.csv")
                $timeline = for ($second = 0; $second -le $WarmupSeconds; $second++) {
                    if ($second) { Start-Sleep -Seconds 1 }
                    $app.Refresh()
                    [pscustomobject]@{
                        ElapsedMs = $watch.ElapsedMilliseconds - $ready
                        WorkingSetMiB = [math]::Round($app.WorkingSet64 / 1MB, 2)
                        PrivateMiB = [math]::Round($app.PrivateMemorySize64 / 1MB, 2)
                    }
                }
                $timeline | Export-Csv -LiteralPath $trace -NoTypeInformation -NoClobber
            } else { Start-Sleep -Seconds $WarmupSeconds }
            $app.Refresh()
            if ($app.HasExited) { throw 'Exited before idle sample' }
            $row.SampleAfterReadyMs = $watch.ElapsedMilliseconds - $ready
            $cpu = $app.TotalProcessorTime
            $uiCycles = [NativeProbe]::UiCycles($app.Id)
            $cycles = [NativeProbe]::Cycles($app)
            $sample = [Diagnostics.Stopwatch]::StartNew()
            Start-Sleep -Seconds $SampleSeconds
            $sample.Stop()
            $row.Cycles = [NativeProbe]::Cycles($app) - $cycles
            $row.UiCycles = [NativeProbe]::UiCycles($app.Id) - $uiCycles
            $app.Refresh()
            if ($app.HasExited) { throw 'Exited during idle sample' }
            $row.CpuMs = ($app.TotalProcessorTime - $cpu).TotalMilliseconds
            $row.ElapsedMs = [math]::Round($sample.Elapsed.TotalMilliseconds, 3)
            $core = 100 * $row.CpuMs / $row.ElapsedMs
            $row.OneCorePct = [math]::Round($core, 6)
            $row.MachinePct = [math]::Round($core / $row.LogicalProcessors, 6)
        } else {
            Start-Sleep -Milliseconds $(if ($scene -match 'split|graph') { 2500 } else { 500 })
            $app.Refresh()
        }
        $row.WorkingSetMiB = [math]::Round($app.WorkingSet64 / 1MB, 2)
        $row.PrivateMiB = [math]::Round($app.PrivateMemorySize64 / 1MB, 2)
        if ($Capture) {
            # Suppress the caret in both versions, so active blink phase cannot change the result.
            [NativeProbe]::SimulateFocus($app.Id, $false)
            $png = Join-Path (Split-Path -Parent $Output) "$Build-$Name-$Round.png"
            if (Test-Path -LiteralPath $png) { throw "Capture exists at $png" }
            [void][NativeProbe]::Screenshot($app.Id, $png, $false)
        }
        if ($scene -eq 'bench') {
            # Validate that the graph changed and time 21 alternating zoom/repaints, after idle sampling.
            $probe = [NativeProbe]::Screenshot($app.Id, $null, $true)
            $row.WheelPaintMedianMs = [math]::Round($probe[2], 3)
            $row.WheelPaintP95Ms = [math]::Round($probe[3], 3)
        }
        $result = [pscustomobject]$row
        $result | Export-Csv -LiteralPath $Output -NoTypeInformation -Encoding UTF8 -Append:($script:rows -gt 0) -NoClobber:($script:rows -eq 0)
        $script:rows++
        Write-Output "$Build $Name #$Round ready $ready ms, WS $($row.WorkingSetMiB) MiB, private $($row.PrivateMiB) MiB, CPU $($row.CpuMs) ms, cycles $($row.Cycles)"
    } finally {
        if ($app) {
            if (!$app.HasExited) {
                [void]$app.CloseMainWindow()
                if (!$app.WaitForExit(5000)) {
                    $app.Kill()
                    if (!$app.WaitForExit(5000)) { throw "Process still using $scratch" }
                }
            }
            $app.Dispose()
        }
        Remove-TestProfile $scratch
    }
}

if (![IO.Path]::IsPathRooted($Output)) { $Output = Join-Path $root $Output }
$Output = [IO.Path]::GetFullPath($Output)
Confirm-PlainPath $Output
if ((Test-Path -LiteralPath $Output) -or [IO.Path]::GetExtension($Output) -ne '.csv') { throw 'Choose a new CSV path.' }
[void][IO.Directory]::CreateDirectory((Split-Path -Parent $Output))
$binaries = [ordered]@{}
if ($Builds -ne 'After') { $binaries.Before = $Before }
if ($Builds -ne 'Before') { $binaries.After = $After }
$hashes = @{}
foreach ($key in @($binaries.Keys)) {
    $path = $binaries[$key]
    if (![IO.Path]::IsPathRooted($path)) { $path = Join-Path $root $path }
    $binaries[$key] = (Get-Item -LiteralPath $path).FullName
    $hashes[$key] = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
}
$self = Get-Process -Id $PID
$priority = $self.PriorityClass
$saved = @{}
foreach ($name in 'TEMP','TMP','STRATANOTE_TEST_VAULT','STRATANOTE_SCENE') {
    $saved[$name] = [Environment]::GetEnvironmentVariable($name)
}
$rows = 0
try {
    $self.PriorityClass = 'BelowNormal'
    . (Join-Path $PSScriptRoot 'native-probe.ps1')
    for ($round = 1; $round -le $Repeats; $round++) {
        $order = @($binaries.Keys)
        if ($round % 2 -eq 0) { [array]::Reverse($order) }
        foreach ($sceneName in $scenes) {
            foreach ($build in $order) { Invoke-IdleCase $build $sceneName $round }
        }
    }
    Write-Output "Saved $rows samples at $Output"
} finally {
    $self.PriorityClass = $priority
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
