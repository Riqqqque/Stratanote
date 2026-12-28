# Run after checking local game and resource constraints. Use only the local
# fixture-aware builds. The caller removes the reported scratch tree after review.
param(
    [string]$NativeExe = 'native/target/stage/Stratanote.exe',
    [string]$OldExe = 'artifacts/next/Stratanote/Stratanote.exe',
    [switch]$ScreenshotsOnly,
    [string]$Scenes = 'editor,split,graph,charcoal-split-back,paper-split,settings,backup,vault-sync,sharing,source,welcome'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'artifacts/native'
$run = Join-Path $out 'run'
$csv = Join-Path $out 'measurements.csv'
$timer = [Diagnostics.Stopwatch]::StartNew()
$sceneNames = @($Scenes -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($name in $sceneNames) {
    if ($name -notmatch '^[a-z][a-z-]*$' -or $name -eq 'bench') { throw "Invalid screenshot scene $name" }
}
function Resolve-Binary([string]$Path) {
    if (![IO.Path]::IsPathRooted($Path)) { $Path = Join-Path $root $Path }
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer) { throw "Expected a binary at $Path" }
    $file.FullName
}
$NativeExe = Resolve-Binary $NativeExe
if (!$ScreenshotsOnly) { $OldExe = Resolve-Binary $OldExe }
for ($path = $run; $path; $path = Split-Path -Parent $path) {
    if ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected link at $path"
    }
}
if ((Test-Path -LiteralPath $run) -and (Get-ChildItem -LiteralPath $run -Force | Select-Object -First 1)) {
    throw "Refusing to reuse populated scratch $run"
}
function Confirm-Output([string]$Path) {
    if ((Test-Path -LiteralPath $Path) -and ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected output link at $Path"
    }
}

. (Join-Path $PSScriptRoot 'native-probe.ps1')

function Get-AppMemory([int]$AppId) {
    # Resolve descendants transitively, including all WebView2 processes.
    $table = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId -OperationTimeoutSec 5
    $ids = @($AppId)
    do {
        $added = @($table | Where-Object { $_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids } |
            Select-Object -ExpandProperty ProcessId)
        $ids += $added
    } while ($added.Count)
    $all = @(Get-Process -Id $ids -ErrorAction SilentlyContinue)
    if ($AppId -notin $all.Id) { throw 'Application exited during memory sampling' }
    [pscustomobject]@{
        Processes = $all.Count
        WebViews = @($all | Where-Object ProcessName -eq 'msedgewebview2').Count
        WorkingSetMiB = [math]::Round(($all | Measure-Object WorkingSet64 -Sum).Sum / 1MB, 2)
        PrivateMiB = [math]::Round(($all | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 2)
    }
}

function Invoke-Scene([string]$Build, [string]$Scene, [int]$Notes, [int]$Round, [string]$Shot) {
    if ($timer.Elapsed.TotalMinutes -gt 4) { throw 'Run time limit reached' }
    $native = $Build -eq 'native'
    $bench = $Scene -eq 'bench'
    $measure = $bench -or (!$ScreenshotsOnly -and $Scene -in 'editor','welcome')
    $exe = if ($native) { $NativeExe } else { $OldExe }
    $folder = if ($bench) { "Bench$Notes" } else { 'Example' }
    $profile = if ($bench) { "profile-$Build-$Notes" } else { "profile-$Scene" }
    $env:TEMP = Join-Path $run $profile
    [void][IO.Directory]::CreateDirectory($env:TEMP)
    $env:TMP = $env:TEMP
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $env:TEMP 'StratanoteTestProfile'
    $env:STRATANOTE_TEST_VAULT = (Resolve-Path -LiteralPath (Join-Path $run $folder)).Path
    $env:STRATANOTE_SCENE = $Scene
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $app = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    try {
        $app.PriorityClass = 'BelowNormal'
        do {
            $app.Refresh()
            $title = $app.MainWindowTitle
            if ($app.HasExited -or $watch.ElapsedMilliseconds -gt 60000) { throw "Startup failed $Build $Scene $title" }
            if ($title -match '^Stratanote ready (\d+)\b') { break }
            Start-Sleep -Milliseconds 8
        } while ($true)
        $ready = $watch.ElapsedMilliseconds
        if ([int]$Matches[1] -ne $Notes) { throw "Expected $Notes notes, saw $title" }
        Write-Output "$Build $Scene $Notes round $Round ready $ready ms ($title)"
        $report = $title
        if ($bench) {
            do {
                Start-Sleep -Milliseconds 40
                $app.Refresh()
                $report = $app.MainWindowTitle
                if ($app.HasExited -or $watch.ElapsedMilliseconds - $ready -gt 90000) { throw "Graph timed out $report" }
            } until ($report -match 'graph two frames/settled')
        }
        # Use the same idle window on both builds. If a large graph takes longer,
        # give it a further half second at rest. Capture only after memory sampling.
        $delay = if ($measure) { 3100 } elseif ($Scene -match 'graph|split') { 2200 } else { 450 }
        $remaining = $delay - ($watch.ElapsedMilliseconds - $ready)
        Start-Sleep -Milliseconds ([Math]::Max([long]500, [long]$remaining))
        $row = [ordered]@{
            Build = $Build; Scene = $Scene; Notes = $Notes; Round = $Round; ReadyMs = $ready
            SampleAfterReadyMs = $null; Processes = $null; WebViews = $null
            WorkingSetMiB = $null; PrivateMiB = $null
            SearchMedianMs = $null; SearchP95Ms = $null; GraphTwoFramesMs = $null; GraphSettledMs = $null
            Nodes = $null; Edges = $null; IndexAfterFirstMs = $null; WheelPaintMedianMs = $null; WheelPaintP95Ms = $null
            InitialTitle = $title; FinalTitle = $report
        }
        if ($measure) {
            $memory = Get-AppMemory $app.Id
            $row.SampleAfterReadyMs = $watch.ElapsedMilliseconds - $ready
            foreach ($field in $memory.PSObject.Properties) { $row[$field.Name] = $field.Value }
            if (($row.WebViews -eq 0) -ne $native) { throw "Unexpected WebView2 count for $Build" }
            if ($bench) {
                if ($report -notmatch 'search median/p95 ([\d.]+)/([\d.]+) graph two frames/settled ([\d.]+)/([\d.]+)') {
                    throw "Invalid benchmark report $report"
                }
                $row.SearchMedianMs = [double]$Matches[1]
                $row.SearchP95Ms = [double]$Matches[2]
                $row.GraphTwoFramesMs = [double]$Matches[3]
                $row.GraphSettledMs = [double]$Matches[4]
                if ($native -and $report -match 'nodes/edges \((\d+), (\d+)\)') {
                    $row.Nodes = [int]$Matches[1]
                    $row.Edges = [int]$Matches[2]
                    if ($report -match 'index after first ([\d.]+)') { $row.IndexAfterFirstMs = [double]$Matches[1] }
                }
            }
        }
        if ($Shot) {
            $png = Join-Path $out "native-$Shot.png"
            Confirm-Output $png
            $size = [NativeProbe]::Screenshot($app.Id, $png, $bench)
            Write-Output "Captured native-$Shot.png $($size[0])x$($size[1])"
            if ($bench) {
                $row.WheelPaintMedianMs = [math]::Round($size[2], 3)
                $row.WheelPaintP95Ms = [math]::Round($size[3], 3)
            }
        }
        if ($measure) {
            $sample = [pscustomobject]$row
            $sample | Export-Csv -LiteralPath $csv -NoTypeInformation -Encoding UTF8 -Append:($script:rows -gt 0)
            $script:rows++
            Write-Output ($sample | ConvertTo-Json -Compress)
        }
    } finally {
        if (!$app.HasExited) {
            [void]$app.CloseMainWindow()
            if (!$app.WaitForExit(2500)) { $app.Kill(); [void]$app.WaitForExit(2500) }
        }
        $app.Dispose()
        if (!$native) { Start-Sleep -Milliseconds 500 }
    }
}

$rows = 0
$self = Get-Process -Id $PID
$priority = $self.PriorityClass
$saved = @{}
foreach ($key in 'TEMP','TMP','WEBVIEW2_USER_DATA_FOLDER','STRATANOTE_TEST_VAULT','STRATANOTE_SCENE','UV_THREADPOOL_SIZE') {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key)
}
try {
    $self.PriorityClass = 'BelowNormal'
    $env:UV_THREADPOOL_SIZE = '2'
    Write-Output "Scratch $run"
    Write-Output "Native SHA256 $((Get-FileHash -LiteralPath $NativeExe).Hash)"
    $options = @()
    if ($ScreenshotsOnly) { $options += '--screenshots-only' } else {
        Confirm-Output $csv
        Write-Output "WebView SHA256 $((Get-FileHash -LiteralPath $OldExe).Hash)"
    }
    node --v8-pool-size=1 (Join-Path $PSScriptRoot 'native-fixtures.mjs') @options
    if ($LASTEXITCODE) { throw 'Fixture creation failed' }
    if (!$ScreenshotsOnly) {
        # Round 0 warms each build and its own profile. Compare only rounds 1-3.
        foreach ($round in 0..3) {
            $order = if ($round -eq 2) { 'native','webview' } else { 'webview','native' }
            foreach ($build in $order) {
                $shot = if ($round -eq 3 -and $build -eq 'native') { 'bench-1000' } else { '' }
                Invoke-Scene $build 'bench' 1000 $round $shot
            }
        }
        Invoke-Scene 'native' 'bench' 10000 0 ''
        Invoke-Scene 'native' 'bench' 10000 1 'bench-10000'
        if ('editor' -notin $sceneNames) { Invoke-Scene 'native' 'editor' 12 1 '' }
    }
    foreach ($scene in $sceneNames) {
        $notes = if ($scene -eq 'welcome') { 0 } else { 12 }
        Invoke-Scene 'native' $scene $notes 1 $scene
    }
    Write-Output "Finished in $([math]::Round($timer.Elapsed.TotalSeconds, 1)) seconds"
} finally {
    $self.PriorityClass = $priority
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
