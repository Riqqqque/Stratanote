# Black-box tests for the native Windows app. No global keys, focus or clipboard.
# The caller owns cleanup of the exact scratch path printed below.
param([string]$Binary = 'native/target/stage/Stratanote.exe')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (![IO.Path]::IsPathRooted($Binary)) { $Binary = Join-Path $root $Binary }
$exe = (Resolve-Path -LiteralPath $Binary).Path
$output = Join-Path $root 'artifacts'
if (!(Test-Path -LiteralPath $output)) { New-Item -ItemType Directory -Path $output | Out-Null }
for ($dir = (Get-Item -LiteralPath $output); $dir; $dir = $dir.Parent) {
    if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link at $dir" }
}
$scratch = Join-Path $output ('native-desktop-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
Write-Output "Scratch $scratch"

if (!('StratanoteNativeTest' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class NotePhotoDrop {
 [DllImport("kernel32.dll")] static extern IntPtr GlobalAlloc(uint flags,UIntPtr size);
 [DllImport("kernel32.dll")] static extern IntPtr GlobalLock(IntPtr handle);
 [DllImport("kernel32.dll")] static extern bool GlobalUnlock(IntPtr handle);
 [DllImport("kernel32.dll")] static extern IntPtr GlobalFree(IntPtr handle);
 [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr w,uint msg,IntPtr wp,IntPtr lp);
 [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out uint id);
 public static void Send(IntPtr window,int pid,int x,int y,string path) {
    uint id;
    if(GetWindowThreadProcessId(window,out id)==0 || id!=pid) throw new Exception("Invalid test window");
    var names=Encoding.Unicode.GetBytes(path+"\0\0");
    var h=GlobalAlloc(66,(UIntPtr)(20+names.Length));
    var ptr=GlobalLock(h);
    if(ptr==IntPtr.Zero) throw new Exception("Allocation failed");
    Marshal.Copy(new int[]{20,x,y,0,1},0,ptr,5);
    Marshal.Copy(names,0,IntPtr.Add(ptr,20),names.Length);
    GlobalUnlock(h);
    if(!PostMessageW(window,0x233,h,IntPtr.Zero)){GlobalFree(h);throw new Exception("Cannot post drop");}
 }
}
public static class StratanoteNativeTest {
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll", SetLastError = true)]
    static extern IntPtr SendMessageTimeoutW(IntPtr window, uint msg, IntPtr wp, IntPtr lp,
        uint flags, uint timeout, out IntPtr result);
    public static void Send(IntPtr window, int pid, uint msg, int wp, int lp) {
        uint owner;
        IntPtr result;
        if (GetWindowThreadProcessId(window, out owner) == 0 || owner != pid)
            throw new Exception("Test window no longer belongs to this process.");
        if (SendMessageTimeoutW(window, msg, (IntPtr)wp, (IntPtr)lp, 3, 3000, out result) == IntPtr.Zero)
            throw new Exception("Native message failed or timed out: " + Marshal.GetLastWin32Error());
    }
}
'@
}

function Send-NoteKey([int]$Code, [switch]$Ctrl, [switch]$Shift) {
    $flags = 1
    if ($Ctrl) { $flags = $flags -bor 0x10000000 }
    if ($Shift) { $flags = $flags -bor 0x20000000 }
    [StratanoteNativeTest]::Send($window, $app.Id, 0x100, $Code, $flags)
}
function Send-NoteText([string]$Text) {
    foreach ($unit in $Text.ToCharArray()) {
        [StratanoteNativeTest]::Send($window, $app.Id, 0x102, [int]$unit, 1)
    }
}
function Send-NoteClick([int]$X, [int]$Y, [switch]$Right) {
    $prior = [StratanoteNativeTest]::SetThreadDpiAwarenessContext([IntPtr](-4))
    try {
        $scale = [StratanoteNativeTest]::GetDpiForWindow($window) / 96.0
        $point = [int][Math]::Round($X * $scale) -bor ([int][Math]::Round($Y * $scale) -shl 16)
        if ($Right) {
            [StratanoteNativeTest]::Send($window, $app.Id, 0x204, 2, $point)
            [StratanoteNativeTest]::Send($window, $app.Id, 0x205, 0, $point)
            return
        }
        [StratanoteNativeTest]::Send($window, $app.Id, 0x201, 1, $point)
        [StratanoteNativeTest]::Send($window, $app.Id, 0x202, 0, $point)
    } finally {
        [void][StratanoteNativeTest]::SetThreadDpiAwarenessContext($prior)
    }
}
function Send-NoteDrag([int]$X,[int]$Y,[int]$EndX,[int]$EndY,[switch]$Cancel) {
    $prior = [StratanoteNativeTest]::SetThreadDpiAwarenessContext([IntPtr](-4))
    try {
        $scale = [StratanoteNativeTest]::GetDpiForWindow($window) / 96.0
        $from = [int][Math]::Round($X * $scale) -bor ([int][Math]::Round($Y * $scale) -shl 16)
        $to = [int][Math]::Round($EndX * $scale) -bor ([int][Math]::Round($EndY * $scale) -shl 16)
        [StratanoteNativeTest]::Send($window,$app.Id,0x201,1,$from)
        [StratanoteNativeTest]::Send($window,$app.Id,0x200,1,$to)
        if ($Cancel) { Send-NoteKey 27 }
        [StratanoteNativeTest]::Send($window,$app.Id,0x202,0,$to)
    } finally {
        [void][StratanoteNativeTest]::SetThreadDpiAwarenessContext($prior)
    }
}
function Select-TestNote([string]$Name) {
    Send-NoteKey 79 -Ctrl
    Send-NoteText $Name
    Send-NoteKey 13
}
function Wait-NoteState([string]$Step, [scriptblock]$Condition, [int]$Limit = 3500) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $app.Refresh()
        if ($app.HasExited) { throw "Unexpected exit $($app.ExitCode) at $Step" }
        try { if (& $Condition) { return } }
        catch [IO.IOException] { } # Retry while the file is being replaced.
        Start-Sleep -Milliseconds 20
    } while ($clock.ElapsedMilliseconds -lt $Limit)
    throw "Timed out at $Step ($($app.MainWindowTitle))"
}
function Assert-Note([string]$Step, [string]$Path, [string]$Expected) {
    Wait-NoteState $Step { [IO.File]::Exists($Path) -and [IO.File]::ReadAllText($Path) -ceq $Expected }
    Write-Output "PASS $Step"
}
function Invoke-TestWindow([scriptblock]$Actions, [string]$Scene = 'test') {
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.WorkingDirectory = Split-Path -Parent $exe
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WindowStyle = 'Hidden'
    foreach ($key in 'TEMP', 'TMP', 'APPDATA', 'LOCALAPPDATA') { $start.EnvironmentVariables[$key] = $profileDir }
    $start.EnvironmentVariables['STRATANOTE_TEST_VAULT'] = $vault
    $start.EnvironmentVariables['STRATANOTE_SCENE'] = $Scene
    $app = [Diagnostics.Process]::Start($start)
    try {
        $app.PriorityClass = 'BelowNormal'
        Wait-NoteState 'offscreen startup' { $app.MainWindowTitle -like 'Stratanote ready*' } 12000
        $window = $app.MainWindowHandle
        & $Actions
        if (!$app.HasExited) {
            if (!$app.CloseMainWindow() -or !$app.WaitForExit(3000)) { throw 'Normal close failed' }
            if ($app.ExitCode -ne 0) { throw "Exit code $($app.ExitCode)" }
        }
    } finally {
        if (!$app.HasExited) { $app.Kill(); $app.WaitForExit(3000) | Out-Null }
        $app.Dispose()
    }
}
function Invoke-NoteCase([string]$Name, [scriptblock]$Actions) {
    $vault = Join-Path $scratch $Name
    $profileDir = Join-Path $scratch "$Name-profile"
    New-Item -ItemType Directory -Path $vault, $profileDir | Out-Null
    $homeNote = Join-Path $vault 'Field notes.md'
    $target = Join-Path $vault 'Target.md'
    [IO.File]::WriteAllText($homeNote, 'First line')
    [IO.File]::WriteAllText($target, 'Disposable target')
    try { & $Actions }
    catch {
        $failures.Add("$Name - $($_.Exception.Message)")
        Write-Output "FAIL $Name - $($_.Exception.Message)"
    }
}

$failures = [Collections.Generic.List[string]]::new()
Invoke-NoteCase 'first-use' {
    $defaultDir = Join-Path $profileDir 'StratanoteTestConfig\Documents\Stratanote'
    Invoke-TestWindow {
        Send-NoteClick 815 412
        Send-NoteText 'Start typing'
        Assert-Note 'welcome new note to typing' (Join-Path $defaultDir 'Untitled.md') 'Start typing'
        Send-NoteClick 91 63
        Send-NoteText '[[Untitled]]'
        Assert-Note 'sidebar new note with link' (Join-Path $defaultDir 'Untitled 2.md') '[[Untitled]]'
        Send-NoteKey 78 -Ctrl
        Send-NoteText 'Third'
        Assert-Note 'Ctrl+N without dialog' (Join-Path $defaultDir 'Untitled 3.md') 'Third'
    } -Scene welcome
}
Invoke-NoteCase 'rail-and-theme' {
    $prefs = Join-Path $profileDir 'StratanoteTestConfig/desktop.json'
    Invoke-TestWindow {
        Send-NoteClick 22 21
        Send-NoteClick 22 65
        Send-NoteText 'From the rail'
        Assert-Note 'rail creates a note with the sidebar closed' (Join-Path $vault 'Untitled.md') 'From the rail'
        Send-NoteClick 22 100
        Send-NoteText 'Target'
        Send-NoteKey 13
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' found'
        Assert-Note 'quick switcher below new note' $target 'Disposable target found'
        Send-NoteKey 71 -Ctrl
        Send-NoteClick 22 65
        Send-NoteText 'From the graph'
        Assert-Note 'rail creates a note from graph view' (Join-Path $vault 'Untitled 2.md') 'From the graph'
    }
    if (([IO.File]::ReadAllText($prefs) | ConvertFrom-Json).theme -ne 1) { throw 'Fresh profile should use Charcoal' }
    Write-Output 'PASS fresh profile defaults to Charcoal'
    Invoke-TestWindow {
        Send-NoteKey 188 -Ctrl
        Send-NoteKey 38
        Send-NoteKey 27
    }
    Invoke-TestWindow {}
    if (([IO.File]::ReadAllText($prefs) | ConvertFrom-Json).theme -ne 0) { throw 'Midnight selection was lost' }
    Write-Output 'PASS existing Midnight preference survives restart'
}
Invoke-NoteCase 'edit' {
    $text = 'A note with [[Target]]'
    Invoke-TestWindow {
        Send-NoteKey 65 -Ctrl
        Send-NoteText 'X'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'replace selection' $homeNote 'X'
        Send-NoteKey 90 -Ctrl
        Send-NoteKey 83 -Ctrl
        Assert-Note 'undo' $homeNote 'First line'
        Send-NoteKey 65 -Ctrl
        Send-NoteText $text
        Assert-Note 'typing autosave' $homeNote $text
    }
    Invoke-TestWindow {
        Send-NoteKey 35 -Ctrl
        Send-NoteText '!'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'reopen and append' $homeNote ($text + '!')
        Send-NoteKey 78 -Ctrl -Shift
        Send-NoteText 'New test note'
        Send-NoteKey 13
        Send-NoteText 'Created here'
        Assert-Note 'create and edit' (Join-Path $vault 'New test note.md') 'Created here'
    }
}
Invoke-NoteCase 'projects' {
    $projects = Join-Path $profileDir 'StratanoteTestConfig\Documents\Stratanote Projects'
    $first = Join-Path $projects 'Atlas\Untitled.md'
    $second = Join-Path $projects 'Research\Untitled.md'
    Invoke-TestWindow {
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' saved'
        Send-NoteClick 95 19
        Send-NoteKey 13
        Send-NoteText 'Atlas'
        Send-NoteKey 13
        Send-NoteText 'First project'
        Assert-Note 'old notebook flushed before switching' $homeNote 'First line saved'
        Assert-Note 'private project starts ready to type' $first 'First project'
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' edit'
        Send-NoteKey 80 -Ctrl -Shift
        Send-NoteKey 13
        Send-NoteText 'Research'
        Send-NoteKey 13
        Send-NoteText 'Second project'
        Assert-Note 'separate project with same note name' $second 'Second project'
        Assert-Note 'edits stay with prior project' $first 'First project edit'
    }
    Invoke-TestWindow {
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' reopened'
        Assert-Note 'last private project survives restart' $second 'Second project reopened'
        Send-NoteKey 80 -Ctrl -Shift
        1..3 | ForEach-Object { Send-NoteKey 9 }
        Send-NoteKey 13
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' returned'
        Assert-Note 'recent projects reopen independently' $first 'First project edit returned'
        Assert-Note 'return kept other project intact' $second 'Second project reopened'
    } -Scene project-resume
}
Invoke-NoteCase 'drop-photo' {
    $icon = (Resolve-Path -LiteralPath (Join-Path $root 'src-tauri/icons/icon.png')).Path
    Invoke-TestWindow {
        $scale = [StratanoteNativeTest]::GetDpiForWindow($window) / 96.0
        [NotePhotoDrop]::Send($window, $app.Id, 800*$scale, 142*$scale, $icon)
        Wait-NoteState 'Windows file drop imported' { [IO.File]::ReadAllText($homeNote).StartsWith('![Photo]') }
        $imported = [IO.File]::ReadAllText($homeNote)
        Send-NoteDrag 800 225 983 225
        Wait-NoteState 'dropped image moved' { [IO.File]::ReadAllText($homeNote) -ne $imported }
        Send-NoteKey 90 -Ctrl
        Assert-Note 'undo dropped photo move' $homeNote $imported
        Send-NoteKey 90 -Ctrl
        Assert-Note 'undo Windows photo drop' $homeNote 'First line'
    }
}
Invoke-NoteCase 'move-photo' {
    $bytes = [IO.File]::ReadAllBytes((Join-Path $root 'src-tauri\icons\icon.png'))
    $src = '![Photo](data:image/png;base64,' + [Convert]::ToBase64String($bytes) + ')'
    $before = $src + "`nOriginal text"
    [IO.File]::WriteAllText($homeNote,$before)
    Invoke-TestWindow {
        Send-NoteDrag 540 200 810 200 -Cancel
        Send-NoteKey 83 -Ctrl
        Assert-Note 'Escape cancels an image drag' $homeNote $before
        Send-NoteDrag 540 200 810 200
        Send-NoteKey 83 -Ctrl
        Wait-NoteState 'photo moved horizontally' { [IO.File]::ReadAllText($homeNote).Contains('stratanote-x:') }
        Write-Output 'PASS drag the preview sideways'
        Send-NoteKey 90 -Ctrl
        Send-NoteKey 83 -Ctrl
        Assert-Note 'undo photo placement in one step' $homeNote $before
        Start-Sleep -Milliseconds 100
        Send-NoteDrag 540 200 730 475
        Send-NoteKey 83 -Ctrl
        Wait-NoteState 'photo moved below prose' { [IO.File]::ReadAllText($homeNote).StartsWith("Original text`n") }
        Write-Output 'PASS move a photo below text'
    }
    $saved = [IO.File]::ReadAllText($homeNote)
    if (($saved.Split([string[]]@('![Photo]'),[StringSplitOptions]::None)).Length -ne 2) {throw 'Image was duplicated or lost'}
    Invoke-TestWindow {
        Send-NoteKey 83 -Ctrl
        Assert-Note 'position survives restart' $homeNote $saved
    }
}
Invoke-NoteCase 'link-picker' {
    Invoke-TestWindow {
        Send-NoteKey 65 -Ctrl
        Send-NoteClick 1158 58
        Send-NoteText 'Target'
        Send-NoteKey 13
        Send-NoteKey 83 -Ctrl
        Assert-Note 'toolbar link with selected text' $homeNote '[[Target|First line]]'
        Send-NoteKey 90 -Ctrl
        Send-NoteKey 35 -Ctrl
        Send-NoteKey 75 -Ctrl
        Send-NoteText 'New destination'
        Send-NoteKey 13
        Send-NoteKey 83 -Ctrl
        Assert-Note 'picker creates destination' (Join-Path $vault 'New destination.md') ''
        Assert-Note 'link restored after undo and create' $homeNote 'First line[[New destination]]'
    }
}
Invoke-NoteCase 'motion-preference' {
    $settingsPath = Join-Path $profileDir 'StratanoteTestConfig\desktop.json'
    Invoke-TestWindow {
        Send-NoteKey 188 -Ctrl
        Send-NoteClick 850 330
        Wait-NoteState 'motion setting saved' { (Get-Content -LiteralPath $settingsPath -Raw | ConvertFrom-Json).reduce_motion -eq $true }
        Write-Output 'PASS turn off button movement'
    }
    Invoke-TestWindow {
        Send-NoteKey 188 -Ctrl
        Send-NoteClick 850 330
        Wait-NoteState 'motion setting restored' { (Get-Content -LiteralPath $settingsPath -Raw | ConvertFrom-Json).reduce_motion -eq $false }
        Write-Output 'PASS motion setting persists across restart'
    }
}
Invoke-NoteCase 'right-click' {
    $folder = Join-Path $vault 'Atlas'
    New-Item -ItemType Directory -Path $folder | Out-Null
    [IO.File]::WriteAllText((Join-Path $folder 'Trail.md'), 'Existing')
    $created = Join-Path $folder 'River.md'
    Invoke-TestWindow {
        Send-NoteClick 106 103 -Right
        Send-NoteKey 13
        Send-NoteText 'River'
        Send-NoteKey 13
        Send-NoteText 'Draft'
        Assert-Note 'folder menu creates within that folder' $created 'Draft'
        Send-NoteClick 833 150 -Right
        Send-NoteKey 13
        Assert-Note 'editor context undo' $created ''
        Send-NoteClick 833 150 -Right
        Send-NoteKey 40
        Send-NoteKey 40
        Send-NoteKey 13
        Assert-Note 'editor context redo' $created 'Draft'
        Send-NoteClick 322 23 -Right
        Send-NoteKey 13
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' edit'
        Assert-Note 'tab context opens the requested note' $homeNote 'First line edit'
    }
}
Invoke-NoteCase 'graph-context' {
    Invoke-TestWindow {
        Send-NoteKey 71 -Ctrl
        Start-Sleep -Milliseconds 180
        Send-NoteClick 605 305 -Right
        Send-NoteKey 27
        foreach ($node in @(@(485,220,'River'),@(1060,260,'Lake'),@(1010,610,'Ocean'))) {
            Send-NoteClick $node[0] $node[1] -Right
            Send-NoteClick ($node[0]+34) ($node[1]+19)
            Send-NoteText $node[2]
            Send-NoteKey 13
            Assert-Note "create $($node[2]) without opening editor" (Join-Path $vault ($node[2]+'.md')) ''
            Start-Sleep -Milliseconds 100
        }
        Send-NoteClick 550 360 -Right
        Send-NoteKey 13
        Send-NoteText 'Target'
        Send-NoteKey 13
        Send-NoteKey 27
        Assert-Note 'duplicate dot cannot overwrite existing Markdown' $target 'Disposable target'
        Send-NoteClick 485 220 -Right
        Send-NoteKey 13
        Send-NoteClick 1060 260
        Send-NoteDrag 1060 260 1010 610
        Send-NoteClick 1010 610
        Send-NoteClick 485 220
        Send-NoteKey 83 -Ctrl
        Assert-Note 'context source links to existing note' (Join-Path $vault 'River.md') '[[Lake]]'
        Assert-Note 'link mode persists for drag' (Join-Path $vault 'Lake.md') '[[Ocean]]'
        Assert-Note 'link mode persists for clicks after drag' (Join-Path $vault 'Ocean.md') '[[River]]'
        Send-NoteKey 27
        Send-NoteClick 485 220
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' downstream'
        Assert-Note 'Esc returns to click to open' (Join-Path $vault 'River.md') '[[Lake]] downstream'
    }
    Invoke-TestWindow {
        Select-TestNote 'Ocean'
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' reopened'
        Assert-Note 'graph notes persist on restart' (Join-Path $vault 'Ocean.md') '[[River]] reopened'
    }
}
Invoke-NoteCase 'graph-layout-restart' {
    Invoke-TestWindow {
        Send-NoteKey 71 -Ctrl
        Start-Sleep -Milliseconds 180
        Send-NoteKey 187 # Zoom in before placement so the saved camera matters.
        foreach ($node in @(@(480,220,'Summit'),@(1080,628,'Harbor'))) {
            Send-NoteClick $node[0] $node[1] -Right
            Send-NoteKey 13
            Send-NoteText $node[2]
            Send-NoteKey 13
            Assert-Note "place $($node[2]) in graph" (Join-Path $vault ($node[2]+'.md')) ''
            Start-Sleep -Milliseconds 100
        }
        Send-NoteDrag 480 220 560 300
        Send-NoteDrag 420 680 484 636 # Pan both points by (+64,-44), then quit immediately.
    }
    Invoke-TestWindow {
        foreach ($node in @(@(624,256,'Summit'),@(1144,584,'Harbor'))) {
            $path = Join-Path $vault ($node[2]+'.md')
            $expected = ''
            # Opposite near-edge clicks catch drift that a single center hit would miss.
            foreach ($offset in @(@(0,0),@(-8,0),@(8,0),@(0,-8),@(0,8))) {
                Send-NoteKey 71 -Ctrl
                Start-Sleep -Milliseconds 100
                Send-NoteClick ($node[0]+$offset[0]) ($node[1]+$offset[1])
                Send-NoteKey 35 -Ctrl
                Send-NoteText 'x'
                Send-NoteKey 83 -Ctrl
                $expected += 'x'
                Wait-NoteState "$($node[2]) at restored position + ($offset)" { [IO.File]::ReadAllText($path) -ceq $expected }
            }
            Write-Output "PASS $($node[2]) stays at its zoomed, panned position after restart"
        }
    }
}
Invoke-NoteCase 'graph-link' {
    Invoke-TestWindow {
        Send-NoteKey 71 -Ctrl
        Start-Sleep -Milliseconds 160
        Send-NoteClick 647 60
        Send-NoteClick 1210 60
        Send-NoteText 'Field'
        Send-NoteKey 13
        Send-NoteClick 1210 60
        Send-NoteText 'Target'
        Send-NoteKey 13
        Send-NoteKey 83 -Ctrl
        Assert-Note 'graph creates a persistent link' $homeNote "First line`n`n[[Target]]"
        Send-NoteClick 545 60
        Send-NoteText 'Created in graph'
        Assert-Note 'graph creates editable note' (Join-Path $vault 'Untitled.md') 'Created in graph'
    }
}
Invoke-NoteCase 'move' {
    $moved = Join-Path $vault 'Folder/Moved.md'
    Invoke-TestWindow {
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' [[Target#Route|visit]]'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'link saved' $homeNote 'First line [[Target#Route|visit]]'
        Select-TestNote 'Target'
        Send-NoteKey 113
        Send-NoteText 'Folder/Moved'
        Send-NoteKey 13
        Assert-Note 'switcher and rename' $moved 'Disposable target'
        Assert-Note 'link rewrite' $homeNote 'First line [[Folder/Moved#Route|visit]]'
        if ([IO.File]::Exists($target)) { throw 'Old title remains on disk' }
        Send-NoteKey 46 -Ctrl
        Send-NoteKey 13
        $trash = Join-Path $vault '.stratanote/trash'
        Wait-NoteState 'delete' { ![IO.File]::Exists($moved) -and [IO.Directory]::Exists($trash) }
        $label = Get-ChildItem -LiteralPath $trash -File -Filter '*.txt' |
            Where-Object { [IO.File]::ReadAllText($_.FullName) -ceq 'Folder/Moved.md' } |
            Select-Object -First 1
        if (!$label) { throw 'Missing deletion metadata' }
        Assert-Note 'recoverable delete' ([IO.Path]::ChangeExtension($label.FullName, '.md')) 'Disposable target'
    }
}
Invoke-NoteCase 'restore' {
    Invoke-TestWindow {
        Send-NoteKey 46 -Ctrl
        Send-NoteKey 13
        Wait-NoteState 'delete first note' { ![IO.File]::Exists($homeNote) }
        Start-Sleep -Milliseconds 80
        Send-NoteClick 247 799 # Trash in the fixed 1360 x 820 test scene.
        Send-NoteKey 13
        Assert-Note 'restore from trash' $homeNote 'First line'
    }
}
Invoke-NoteCase 'crash' {
    Invoke-TestWindow {
        Send-NoteKey 65 -Ctrl
        Send-NoteText 'Draft'
        Start-Sleep -Milliseconds 150
        $app.Kill()
        if (!$app.WaitForExit(3000)) { throw 'Process did not terminate' }
        if ([IO.File]::ReadAllText($homeNote) -cne 'First line') { throw 'Autosave already ran before termination' }
        Write-Output 'PASS terminated before disk autosave'
    }
    Invoke-TestWindow {
        Send-NoteKey 83 -Ctrl
        Assert-Note 'restart recovers pre-debounce draft' $homeNote 'Draft'
    }
}
Invoke-NoteCase 'conflict' {
    Invoke-TestWindow {
        Send-NoteKey 65 -Ctrl
        Send-NoteText 'Local draft'
        [IO.File]::WriteAllText($homeNote, 'External edit')
        Send-NoteKey 83 -Ctrl
        Send-NoteKey 13 # Keep drafts as copies.
        Wait-NoteState 'keep local draft as a copy' {
            Get-ChildItem -LiteralPath $vault -File -Filter 'Field notes (recovered *).md' |
                Where-Object { [IO.File]::ReadAllText($_.FullName) -ceq 'Local draft' }
        }
        Write-Output 'PASS local draft recovered separately'
        Assert-Note 'external version preserved' $homeNote 'External edit'
    }
}
Invoke-NoteCase 'navigation' {
    Invoke-TestWindow {
        Send-NoteKey 71 -Ctrl
        Send-NoteKey 69 -Ctrl
        Send-NoteText 'hidden'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'full graph cannot edit a hidden note' $homeNote 'First line'
        Send-NoteKey 71 -Ctrl
        Send-NoteKey 70 -Ctrl -Shift
        Send-NoteText 'disposable'
        Send-NoteKey 13
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' selected'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'full-text selection' $target 'Disposable target selected'
        Select-TestNote 'Field'
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' [[Targ'
        Start-Sleep -Milliseconds 100
        Send-NoteKey 9
        Send-NoteKey 83 -Ctrl
        Assert-Note 'complete wiki link' $homeNote 'First line [[Target]]'
        Send-NoteKey 71 -Ctrl -Shift
        Send-NoteKey 69 -Ctrl
        Send-NoteKey 35 -Ctrl
        $suffix = ' abcde' * 75
        Send-NoteText $suffix
        Send-NoteKey 83 -Ctrl
        Assert-Note 'rapid source edits with split graph' $homeNote ('First line [[Target]]' + $suffix)
        Send-NoteKey 188 -Ctrl
        Send-NoteKey 40
        Send-NoteKey 27
    }
    $prefs = Join-Path $profileDir 'StratanoteTestConfig/desktop.json'
    if (([IO.File]::ReadAllText($prefs) | ConvertFrom-Json).theme -ne 2) {throw 'Paper was not saved'}
    Write-Output 'PASS theme persistence'
}
Invoke-NoteCase 'live-external' {
    $folder = Join-Path $vault 'Research'
    [void][IO.Directory]::CreateDirectory($folder)
    $nested = Join-Path $folder 'Signals.md'
    Invoke-TestWindow {
        # No F5, focus switch, or reopening the note. Typing must extend the
        # external version already displayed in the editor.
        [IO.File]::WriteAllText($homeNote, 'Agent update')
        Start-Sleep -Milliseconds 1200
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' plus local edit'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'live update of open note without refocusing' $homeNote 'Agent update plus local edit'

        # Publish a new file inside an existing subfolder, as an atomic writer would.
        $staged = Join-Path $folder 'Signals.tmp'
        [IO.File]::WriteAllText($staged, '[[Field notes]]')
        [IO.File]::Move($staged, $nested)
        Start-Sleep -Milliseconds 1200
        Select-TestNote 'Research/Signals'
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' found'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'live nested note in quick switcher without F5' $nested '[[Field notes]] found'
    }
}
Invoke-NoteCase 'external' {
    Invoke-TestWindow {
        [IO.File]::WriteAllText($homeNote,'Outside')
        Send-NoteKey 116
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' inside'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'external reload before editing' $homeNote 'Outside inside'
        Send-NoteKey 65 -Ctrl
        Send-NoteText '[[Unwritten]]'
        Send-NoteKey 37
        Send-NoteKey 37
        Send-NoteKey 37
        Send-NoteKey 13 -Ctrl
        Send-NoteText 'Followed'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'create unresolved link' (Join-Path $vault 'Unwritten.md') 'Followed'
    }
}
Invoke-NoteCase 'indexing' {
    $large = Join-Path $vault 'Group'
    [void][IO.Directory]::CreateDirectory($large)
    for ($i = 1; $i -le 2050; $i++) { [IO.File]::WriteAllText((Join-Path $large "Item $i.md"), "Body $i") }
    Invoke-TestWindow {
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' now'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'early save during large-folder startup' $homeNote 'First line now'
        Select-TestNote 'Group/Item 2038'
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' changed'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'open arbitrary catalog note and save' (Join-Path $large 'Item 2038.md') 'Body 2038 changed'
        Start-Sleep -Milliseconds 950
        Send-NoteKey 35 -Ctrl
        Send-NoteText ' again'
        Send-NoteKey 83 -Ctrl
        Assert-Note 'retain edit across scan' (Join-Path $large 'Item 2038.md') 'Body 2038 changed again'
    }
}
if ($failures.Count) { throw ($failures -join [Environment]::NewLine) }
