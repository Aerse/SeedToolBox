# 在临时目录里用假程序演练 install.ps1。不接触任何真实安装和数据。
$ErrorActionPreference = 'Stop'
$install = Join-Path $PSScriptRoot 'install.ps1'
$root = Join-Path $env:TEMP "stb-install-test-$PID"
$source = Join-Path $root 'source'
$target = Join-Path $root 'target'
$exe = Join-Path $target 'SeedToolBox.exe'
$script:failures = 0

# 假程序：按编译时给定的方式响应退出请求。最长活两分钟。
$code = @'
using System; using System.Diagnostics; using System.IO; using System.Threading;
class Fake {
    static int Main() {
        var mode = "MODE";
        if (mode == "crash") return 1;
        if (mode == "hang") { Thread.Sleep(120000); return 0; }
        if (mode == "legacy") { Thread.Sleep(8000); return 0; }
        var id = Process.GetCurrentProcess().Id;
        var quit = new EventWaitHandle(false, EventResetMode.AutoReset, "Local\\SeedToolBoxRs.Quit." + id);
        if (!quit.WaitOne(120000)) return 0;
        if (mode == "refuse") {
            var folder = Path.Combine(Path.GetTempPath(), "SeedToolBox");
            Directory.CreateDirectory(folder);
            File.WriteAllText(Path.Combine(folder, "quit-" + id + ".txt"), "busy-recording");
            Thread.Sleep(120000);
        }
        if (mode == "ignore") Thread.Sleep(120000);
        return 0;
    }
}
'@
$builds = @{}
New-Item -ItemType Directory -Force (Join-Path $root 'builds') | Out-Null
foreach ($mode in 'ok', 'ok2', 'refuse', 'ignore', 'crash', 'hang', 'legacy') {
    $builds[$mode] = Join-Path $root "builds\$mode.exe"
    Add-Type -TypeDefinition $code.Replace('MODE', $mode) -OutputAssembly $builds[$mode] -OutputType WindowsApplication
}
foreach ($folder in 'target\release', 'assets\ocr', 'assets\conpty') {
    New-Item -ItemType Directory -Force (Join-Path $source $folder) | Out-Null
}
function Set-Build($mode) { Copy-Item $builds[$mode] (Join-Path $source 'target\release\seedtoolbox-rs.exe') -Force }
function Set-Asset($name, $text) { [IO.File]::WriteAllText((Join-Path $source "assets\$name"), $text) }
Set-Build ok
foreach ($name in 'ocr\det.onnx', 'ocr\rec.onnx', 'ocr\keys.txt', 'conpty\LICENSE.txt', 'THIRD-PARTY-LICENSES.txt', 'ocr\NOTICE.txt', 'ocr\PaddleOCR-LICENSE.txt', 'ocr\OnnxRuntime-LICENSE.txt', 'ocr\OnnxRuntime-ThirdPartyNotices.txt') { Set-Asset $name "one $name" }
foreach ($name in 'ocr\onnxruntime.dll', 'conpty\conpty.dll', 'conpty\OpenConsole.exe') {
    Copy-Item $builds.ok (Join-Path $source "assets\$name")
}

function Running($path = $exe) {
    @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $path })
}
function Stop-Fakes {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$root\*" } | ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit(10000) | Out-Null
    }
}
# 返回安装脚本的报错；成功时为空。
function Install([hashtable]$more = @{}) {
    try { & $install -Target $target -Source $source -TimeoutSec 8 @more 6>$null | Out-Null; '' }
    catch { $_.Exception.Message }
}
function Snapshot {
    (Get-ChildItem $target -Recurse -File | Where-Object { $_.FullName -notlike "$target\.update\*" } |
        Sort-Object FullName | ForEach-Object { "$($_.FullName)=$((Get-FileHash $_.FullName).Hash)" }) -join "`n"
}
function Check($name, $condition) {
    if ($condition) { Write-Host "通过  $name" }
    else { Write-Host "失败  $name"; $script:failures++ }
}
function Same($from, $to) { (Get-FileHash (Join-Path $source $from)).Hash -eq (Get-FileHash (Join-Path $target $to)).Hash }
function Wait-Running { foreach ($i in 1..50) { if (Running) { return }; Start-Sleep -Milliseconds 200 } }
# 让安装目录里跑着指定行为的“上一版”。
function Use-Installed($mode) {
    Stop-Fakes
    Copy-Item $builds[$mode] $exe -Force
    Start-Process $exe
    Wait-Running
    Start-Sleep -Milliseconds 800
}

try {
    New-Item -ItemType Directory -Force (Join-Path $root 'other') | Out-Null
    Set-Content (Join-Path $root 'other\mine.txt') 'x'
    $keep = $target; $target = Join-Path $root 'other'
    $message = Install
    Check '不往无关的非空目录里装' ($message -like '*不像安装目录*')
    $target = $keep

    $message = Install
    Wait-Running
    Check "首次安装并启动 $message" (!$message -and (Running) -and (Same 'assets\ocr\det.onnx' 'Ocr\det.onnx'))
    New-Item -ItemType Directory -Force (Join-Path $target 'Data') | Out-Null
    Set-Content (Join-Path $target 'Data\sentinel.json') '{"keep":1}'
    $sentinel = (Get-FileHash (Join-Path $target 'Data\sentinel.json')).Hash
    $message = Install @{ Rollback = $true }
    Check '首次安装后没有可换回的版本' ($message -like '*没有可换回*')

    $before = Snapshot; $old = (Running).Id
    Set-Build ok2
    Set-Asset 'ocr\det.onnx' 'two ocr\det.onnx'
    $message = Install @{ Preview = $true }
    Check '预览不改文件也不退出' (!$message -and (Snapshot) -eq $before -and (Running).Id -eq $old)

    $message = Install
    Wait-Running
    Check "普通升级，同长度不同内容的资源也更新 $message" (!$message -and (Running).Id -ne $old -and
        (Same 'target\release\seedtoolbox-rs.exe' 'SeedToolBox.exe') -and (Same 'assets\ocr\det.onnx' 'Ocr\det.onnx'))

    $message = Install @{ Rollback = $true }
    Wait-Running
    Check "手动换回上一版 $message" (!$message -and (Running) -and
        (Get-FileHash $exe).Hash -eq (Get-FileHash $builds.ok).Hash -and
        [IO.File]::ReadAllText((Join-Path $target 'Ocr\det.onnx')) -eq 'one ocr\det.onnx')

    foreach ($case in @(@{ Mode = 'refuse'; Say = '*busy-recording*' }, @{ Mode = 'ignore'; Say = '*仍未退出*' })) {
        Use-Installed $case.Mode
        $before = Snapshot; $old = (Running).Id
        $message = Install
        Check "不肯退出（$($case.Mode)）时放弃安装且不结束进程 $message" ($message -like $case.Say -and
            (Snapshot) -eq $before -and (Running).Id -eq $old)
    }

    Use-Installed legacy
    $message = Install
    Wait-Running
    Check "不支持退出请求的旧版，手动退出后继续安装 $message" (!$message -and (Same 'target\release\seedtoolbox-rs.exe' 'SeedToolBox.exe'))

    foreach ($mode in 'crash', 'hang') {
        Use-Installed ok
        Set-Build $mode
        Set-Asset 'ocr\rec.onnx' "$mode ocr\rec.onnx"
        $before = Snapshot
        $message = Install
        Wait-Running
        Check "新版启动失败（$mode）换回原样并重开旧版 $message" ($message -like '*已换回原样*' -and
            (Snapshot) -eq $before -and (Running))
    }

    Use-Installed ok
    Set-Build ok2
    Remove-Item (Join-Path $target 'Ocr\keys.txt')
    $ocr = Join-Path $target 'Ocr'
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    icacls $ocr /deny "${me}:(WD)" | Out-Null
    try {
        $before = Snapshot
        $message = Install
        Wait-Running
        Check "复制中途失败换回原样 $message" ($message -like '*已换回原样*' -and (Snapshot) -eq $before -and (Running))
    }
    finally { icacls $ocr /remove:d $me | Out-Null }

    Use-Installed ok
    $lock = [IO.File]::Open((Join-Path $target 'Ocr\rec.onnx'), 'Open', 'Read', 'Read')
    try {
        $before = Snapshot
        $message = Install
        Wait-Running
        Check "文件被占用时不改任何文件并重开旧版 $message" ($message -like '*占用*' -and (Snapshot) -eq $before -and (Running))
    }
    finally { $lock.Dispose() }

    Use-Installed ok
    $bench = Join-Path $target 'seedtoolbox-workbench.exe'
    Copy-Item $builds.ignore $bench -Force
    Start-Process $bench
    Start-Sleep -Seconds 1
    $worker = (Running $bench).Id
    Set-Asset 'ocr\det.onnx' 'six ocr\det.onnx'
    $before = Snapshot; $old = (Running).Id
    $message = Install
    Check "工作台占用的组件要更新时延后 $message" ($message -like '*工作台*' -and (Snapshot) -eq $before -and (Running).Id -eq $old)
    Set-Asset 'ocr\det.onnx' ([IO.File]::ReadAllText((Join-Path $target 'Ocr\det.onnx')))
    Set-Asset 'ocr\rec.onnx' ([IO.File]::ReadAllText((Join-Path $target 'Ocr\rec.onnx')))
    $message = Install
    Check "只换主程序时工作台继续运行 $message" (!$message -and (Running $bench).Id -eq $worker)

    Stop-Fakes
    $journal = Join-Path $target '.update\journal.json'
    (Get-Content $journal -Raw).Replace('"done"', '"replacing"') | Set-Content $journal
    Set-Build ok
    $message = Install
    Check '上次中断时先要求回退' ($message -like '*Rollback*')
    $message = Install @{ Rollback = $true }
    Check "中断后回退 $message" (!$message -and !(Test-Path $journal))

    Stop-Fakes
    Set-Asset 'ocr\det.onnx' 'ten ocr\det.onnx'
    $message = Install
    Stop-Fakes
    $bench = Join-Path $target 'seedtoolbox-workbench.exe'
    Start-Process $bench
    Start-Sleep -Seconds 1
    $before = Snapshot
    $message = Install @{ Rollback = $true }
    Check "工作台占用组件时不做一半的回退 $message" ($message -like '*工作台*' -and (Snapshot) -eq $before)
    Stop-Fakes

    $copy = Join-Path $target '.update\old\Ocr\det.onnx'
    $good = [IO.File]::ReadAllBytes($copy)
    [IO.File]::WriteAllText($copy, 'garbage')
    $before = Snapshot
    $message = Install @{ Rollback = $true }
    Check "上一版副本损坏时不覆盖现有文件 $message" ($message -like '*副本已损坏*' -and (Snapshot) -eq $before)
    [IO.File]::WriteAllBytes($copy, $good)
    Stop-Fakes

    $text = [IO.File]::ReadAllText($journal)
    [IO.File]::WriteAllText($journal, '')
    Set-Asset 'ocr\det.onnx' 'new ocr\det.onnx'
    $before = Snapshot
    $message = Install
    Check "安装记录读不出时停止，不丢上一版副本 $message" ($message -like '*读不出*' -and (Snapshot) -eq $before -and
        (Test-Path $copy))
    [IO.File]::WriteAllText($journal, $text)

    Stop-Fakes
    $restore = Join-Path $target 'Data\Backups\restore'
    New-Item -ItemType Directory -Force $restore | Out-Null
    Set-Content (Join-Path $restore 'plan.json') '{"state":"Pending","ops":[]}'
    $message = Install
    Check '恢复备份未完成时不安装' ($message -like '*恢复还没完成*')
    Remove-Item (Join-Path $restore 'plan.json')

    $built = Join-Path $source 'target\release\seedtoolbox-rs.exe'
    $bytes = [IO.File]::ReadAllBytes($built)
    [IO.File]::WriteAllBytes($built, $bytes[0..($bytes.Length / 2)])
    $before = Snapshot
    $message = Install
    Check "截断的构建在预检时拦下 $message" ($message -like '*损坏*' -and (Snapshot) -eq $before)

    Check 'Data 里的文件没有变' ((Get-FileHash (Join-Path $target 'Data\sentinel.json')).Hash -eq $sentinel)
}
finally {
    Stop-Fakes
    Start-Sleep -Milliseconds 500
    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Host "失败 $script:failures 项"
exit $script:failures
