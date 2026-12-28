# Run only with the VITE_DESKTOP_TESTS=1 local test build.
param([string]$Binary = 'src-tauri/target/release/stratanote.exe')
$ErrorActionPreference='Stop'
$bin=(Resolve-Path -LiteralPath $Binary).Path
$dir=Join-Path (Get-Location) ('artifacts/desktop-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
(Get-Process -Id $PID).PriorityClass='BelowNormal'
Write-Output "Scratch $dir"
$env:TEMP=$dir
$env:TMP=$dir
function New-TestVault([string]$name) {
  $target=New-Item -ItemType Directory -Path (Join-Path $dir $name)
  $env:STRATANOTE_TEST_VAULT=$target.FullName
  [IO.File]::WriteAllText((Join-Path $target 'Field notes.md'),'Stratanote desktop fixture v1')
  [IO.File]::WriteAllText((Join-Path $target 'Target.md'),'Disposable target')
}
function Invoke-Scene([string]$scene){
  $env:STRATANOTE_SCENE='check-'+$scene
  $p=Start-Process -FilePath $bin -WindowStyle Hidden -PassThru
  $timer=[Diagnostics.Stopwatch]::StartNew()
  try{
    do{Start-Sleep -Milliseconds 15;$p.Refresh()}until($p.MainWindowTitle -match '^Stratanote (ready|failed)' -or $p.HasExited -or $timer.ElapsedMilliseconds -gt 15000)
    $title=$p.MainWindowTitle
    if($scene -eq 'draft' -and $title -eq 'Stratanote ready KILL'){
      Start-Sleep -Milliseconds 120
      $p.Kill()
      $p.WaitForExit()
      $disk=[IO.File]::ReadAllText((Join-Path $env:STRATANOTE_TEST_VAULT 'Field notes.md'))
      if($disk -ne 'Stratanote desktop fixture v1'){throw 'Draft saved before termination'}
      Write-Output 'PASS terminated before disk autosave'
    }elseif($title -like 'Stratanote ready PASS*'){
      Write-Output "$scene $title"
    }else{ throw "$scene failed after $($timer.ElapsedMilliseconds) ms. $title" }
  }finally{
    if(!$p.HasExited){$p.CloseMainWindow()|Out-Null; if(!$p.WaitForExit(3000)){$p.Kill();$p.WaitForExit()}}
    $p.Dispose()
    Start-Sleep -Milliseconds 550
  }
}
if ($env:STRATANOTE_LIVE_FIXTURE) {
  New-TestVault 'live'
  if ($env:STRATANOTE_LIVE_FIXTURE -notmatch '^http://127\.0\.0\.1:\d+/#invite=[a-zA-Z0-9_-]+$'){throw 'Expected a loopback fixture'}
  [IO.File]::WriteAllText((Join-Path $env:STRATANOTE_TEST_VAULT 'Target.md'), $env:STRATANOTE_LIVE_FIXTURE)
  Remove-Item Env:STRATANOTE_LIVE_FIXTURE
  Invoke-Scene 'live'
  exit
}
New-TestVault 'edit'
$issue=$null
try{Invoke-Scene edit;Invoke-Scene restart}catch{$issue=$_;Write-Output $_.Exception.Message}
New-TestVault 'crash'
Invoke-Scene draft
Invoke-Scene recover
New-TestVault 'tree'
foreach($number in 0..499) {
  [IO.File]::WriteAllText((Join-Path $env:STRATANOTE_TEST_VAULT "Entry $number.md"),"Number $number")
}
Invoke-Scene tree
if($issue){throw $issue}
