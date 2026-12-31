# 把 release 构建安装到一个目录，从不改动其中的 Data。先运行 `cargo build --release`。
#   install.ps1 -Preview     只列出会改的文件和是否需要退出程序
#   install.ps1              安装；失败时换回原样
#   install.ps1 -Rollback    换回上次安装前的版本
# 只请求目标目录里的主程序正常退出，不强制结束；独立工作台不受影响。
param(
    [string]$Target = 'E:\SeedToolBox',
    [string]$Source = (Split-Path $PSScriptRoot -Parent),
    [int]$TimeoutSec = 60,
    [switch]$Preview,
    [switch]$Rollback
)
$ErrorActionPreference = 'Stop'

$manifest = @(
    @{ To = 'SeedToolBox.exe'; From = 'target\release\seedtoolbox-rs.exe' }
    @{ To = 'Ocr\det.onnx'; From = 'assets\ocr\det.onnx' }
    @{ To = 'Ocr\rec.onnx'; From = 'assets\ocr\rec.onnx' }
    @{ To = 'Ocr\keys.txt'; From = 'assets\ocr\keys.txt' }
    @{ To = 'THIRD-PARTY-LICENSES.txt'; From = 'assets\THIRD-PARTY-LICENSES.txt' }
    @{ To = 'Ocr\onnxruntime.dll'; From = 'assets\ocr\onnxruntime.dll' }
    @{ To = 'Ocr\NOTICE.txt'; From = 'assets\ocr\NOTICE.txt' }
    @{ To = 'Ocr\PaddleOCR-LICENSE.txt'; From = 'assets\ocr\PaddleOCR-LICENSE.txt' }
    @{ To = 'Ocr\OnnxRuntime-LICENSE.txt'; From = 'assets\ocr\OnnxRuntime-LICENSE.txt' }
    @{ To = 'Ocr\OnnxRuntime-ThirdPartyNotices.txt'; From = 'assets\ocr\OnnxRuntime-ThirdPartyNotices.txt' }
    @{ To = 'conpty.dll'; From = 'assets\conpty\conpty.dll' }
    @{ To = 'OpenConsole.exe'; From = 'assets\conpty\OpenConsole.exe' }
    @{ To = 'ConPty-LICENSE.txt'; From = 'assets\conpty\LICENSE.txt' }
)

$Target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Target).TrimEnd('\')
$exe = Join-Path $Target 'SeedToolBox.exe'
$work = Join-Path $Target '.update'
$staged = Join-Path $work 'new'
$keeping = Join-Path $work 'old.next'
$previous = Join-Path $work 'old'
$journal = Join-Path $work 'journal.json'

function Get-Hash($path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash }

# 可执行文件要有完整的 PE 头和节，截断的构建在这里拦下。
function Test-Pe($path) {
    $stream = [IO.File]::OpenRead($path)
    try {
        $reader = New-Object IO.BinaryReader($stream)
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) { return $false }
        $stream.Position = 60
        $head = $reader.ReadUInt32()
        if ($head + 24 -gt $stream.Length) { return $false }
        $stream.Position = $head
        if ($reader.ReadUInt32() -ne 0x4550) { return $false }
        $stream.Position = $head + 6
        $sections = $reader.ReadUInt16()
        $stream.Position = $head + 20
        $table = $head + 24 + $reader.ReadUInt16()
        if ($sections -eq 0 -or $table + 40 * $sections -gt $stream.Length) { return $false }
        foreach ($i in 0..($sections - 1)) {
            $stream.Position = $table + 40 * $i + 16
            $size = $reader.ReadUInt32()
            if ([uint64]$size + $reader.ReadUInt32() -gt $stream.Length) { return $false }
        }
        return $true
    }
    finally { $stream.Dispose() }
}

function Test-Locked($path) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { return $false }
    try { [IO.File]::Open($path, 'Open', 'ReadWrite', 'None').Dispose(); return $false }
    catch { return $true }
}

function Get-Running($path) {
    @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($path)) -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $path })
}

function Open-Quit($id) {
    try { [Threading.EventWaitHandle]::OpenExisting("Local\SeedToolBoxRs.Quit.$id") }
    catch { $null }
}

# 请求退出并等待。拒绝或超时都抛错，不结束进程。
function Stop-App {
    foreach ($process in (Get-Running $exe)) {
        $reply = Join-Path $env:TEMP "SeedToolBox\quit-$($process.Id).txt"
        Remove-Item -LiteralPath $reply -ErrorAction SilentlyContinue
        $quit = Open-Quit $process.Id
        if ($quit) {
            [void]$quit.Set()
            $quit.Dispose()
        }
        else {
            Write-Host "正在运行的版本不支持自动退出，请在 $TimeoutSec 秒内从托盘菜单点“退出”。"
        }
        $until = (Get-Date).AddSeconds($TimeoutSec)
        while (!$process.HasExited) {
            if (Test-Path -LiteralPath $reply) {
                Start-Sleep -Milliseconds 100
                $why = Get-Content -LiteralPath $reply -Raw -Encoding UTF8
                Remove-Item -LiteralPath $reply -ErrorAction SilentlyContinue
                throw "程序暂时不能退出：$why。处理完后重新安装。"
            }
            if ((Get-Date) -gt $until) { throw "等了 $TimeoutSec 秒程序仍未退出，已停止安装。" }
            Start-Sleep -Milliseconds 200
        }
    }
}

function Start-Installed { Start-Process explorer.exe "`"$exe`"" }

# 'ok'：建好了退出事件且几秒后还在；'exited'：没起来或退出了；'hung'：一直没准备好。
function Start-Checked {
    Start-Installed
    $seen = $null
    $appear = (Get-Date).AddSeconds([Math]::Min(15, $TimeoutSec))
    $until = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $until) {
        Start-Sleep -Milliseconds 200
        if (!$seen) {
            $seen = Get-Running $exe | Select-Object -First 1
            if (!$seen -and (Get-Date) -gt $appear) { return 'exited' }
            continue
        }
        if ($seen.HasExited) { return 'exited' }
        $quit = Open-Quit $seen.Id
        if ($quit) {
            $quit.Dispose()
            Start-Sleep -Seconds 3
            if ($seen.HasExited) { return 'exited' }
            return 'ok'
        }
    }
    if (!$seen -or $seen.HasExited) { return 'exited' }
    return 'hung'
}

# 写进磁盘而不只是系统缓存。
function Sync-File($path) {
    $stream = [IO.File]::Open($path, 'Open', 'ReadWrite')
    try { $stream.Flush($true) } finally { $stream.Dispose() }
}

# 先写临时文件再整个换上，中断时记录要么是旧的要么是新的。
function Write-Journal($state, $files) {
    $temp = "$journal.tmp"
    @{ State = $state; Files = @($files) } | ConvertTo-Json -Depth 3 |
        Set-Content -LiteralPath $temp -Encoding UTF8
    Sync-File $temp
    if (Test-Path -LiteralPath $journal) { [IO.File]::Replace($temp, $journal, [NullString]::Value) }
    else { [IO.File]::Move($temp, $journal) }
}

# 没有记录是 $null；记录读不懂时停下，不能当作没有而覆盖上一版副本。
function Read-Journal {
    if (!(Test-Path -LiteralPath $journal)) { return }
    try {
        $read = Get-Content -LiteralPath $journal -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($read.State -and $read.Files) { return $read }
    }
    catch { }
    throw "安装记录 $journal 读不出。上一版文件在 $previous，请手动确认后删除该记录。"
}

# 等程序退出后 Windows 放开文件。
function Wait-Unlocked($files) {
    foreach ($file in $files) {
        $to = Join-Path $Target $file.To
        foreach ($try in 1..20) {
            if (!(Test-Locked $to)) { break }
            if ($try -eq 20) { throw "$to 被其他程序占用，没有改动任何文件。" }
            Start-Sleep -Milliseconds 500
        }
    }
}

# 工作台和它的控制台占用着这些组件，不混用新旧版本。
function Assert-WorkbenchFree($files) {
    $components = @($files | Where-Object { $_.Existed -and $_.To -match '\.(dll|onnx|txt|exe)$' -and
        $_.To -ne 'SeedToolBox.exe' -and $_.To -notmatch '(LICENSES?|NOTICE|Notices)\.txt$' })
    if (!$components) { return }
    $holders = @(Get-Running (Join-Path $Target 'seedtoolbox-workbench.exe')) +
        @(Get-Running (Join-Path $Target 'OpenConsole.exe'))
    if ($holders) {
        $names = ($components | ForEach-Object { $_.To }) -join '、'
        throw "这次要更换工作台占用的组件（$names），请在工作结束后关闭工作台再试。"
    }
}

# 损坏的副本不能盖掉现有文件，换回前全部核对一遍。
function Assert-Previous($files) {
    foreach ($file in $files) {
        if ($file.Existed -and (Get-Hash (Join-Path $previous $file.To)) -ne $file.Old) {
            throw "上一版副本已损坏：$($file.To)，没有换回任何文件。"
        }
    }
}

# 把记录里的文件换回原样。
function Restore-Previous($files) {
    Assert-Previous $files
    $failed = @()
    foreach ($file in $files) {
        $to = Join-Path $Target $file.To
        try {
            if ($file.Existed) {
                $from = Join-Path $previous $file.To
                # 没动过的文件不用复制，它可能正被占用。
                if (!(Test-Path -LiteralPath $to -PathType Leaf) -or (Get-Hash $to) -ne (Get-Hash $from)) {
                    Copy-Item -LiteralPath $from -Destination $to -Force
                }
            }
            elseif (Test-Path -LiteralPath $to -PathType Leaf) { Remove-Item -LiteralPath $to -Force }
        }
        catch { $failed += "$($file.To)：$($_.Exception.Message)" }
    }
    if ($failed) { throw "换回上一版时有文件失败，上一版副本在 $previous。$($failed -join '；')" }
}

# 恢复备份做到一半时不换程序。
$plan = Join-Path $Target 'Data\Backups\restore\plan.json'
if (Test-Path -LiteralPath $plan) {
    $state = (Get-Content -LiteralPath $plan -Raw -Encoding UTF8 | ConvertFrom-Json).state
    if ($state -in 'Pending', 'Applying') { throw '有一个备份恢复还没完成。请先启动一次程序，让它完成后再安装。' }
}

if ($Rollback) {
    $last = Read-Journal
    if (!$last -or ($last.State -eq 'done' -and !($last.Files | Where-Object { $_.Existed }))) {
        throw '没有可换回的上一版。'
    }
    if ($Preview) { $last.Files | ForEach-Object { Write-Host "换回 $($_.To)" }; return }
    Assert-Previous $last.Files
    Assert-WorkbenchFree $last.Files
    $wasRunning = [bool](Get-Running $exe)
    Stop-App
    try { Wait-Unlocked $last.Files }
    catch {
        if ($wasRunning) { Start-Installed }
        throw
    }
    # 换到一半中断时，下次要接着回退而不是当作装好了。
    Write-Journal 'replacing' $last.Files
    Restore-Previous $last.Files
    Remove-Item -LiteralPath $journal
    if (Test-Path -LiteralPath $exe) { Start-Installed }
    Write-Host '已换回上一版。'
    return
}

# 预检：任何一项不过都不动现有文件，也不退出程序。
if (Test-Path -LiteralPath $Target -PathType Leaf) { throw "目标是一个文件：$Target" }
if ((Test-Path -LiteralPath $Target) -and (Get-ChildItem -LiteralPath $Target -Force) -and
    !(Test-Path -LiteralPath $exe) -and !(Test-Path -LiteralPath (Join-Path $Target 'Data')) -and
    !(Test-Path -LiteralPath $work)) {
    throw "目标目录非空又不像安装目录：$Target"
}
$last = Read-Journal
if ($last -and $last.State -eq 'replacing') { throw '上次安装中断了，请先运行 install.ps1 -Rollback。' }

$changes = @()
$need = 64MB
foreach ($item in $manifest) {
    $from = Join-Path $Source $item.From
    if (!(Test-Path -LiteralPath $from -PathType Leaf) -or (Get-Item -LiteralPath $from).Length -eq 0) {
        throw "构建不完整，缺少 $from"
    }
    if ($item.To -match '\.(exe|dll)$' -and !(Test-Pe $from)) { throw "文件已损坏或不完整：$from" }
    $to = Join-Path $Target $item.To
    $existed = Test-Path -LiteralPath $to -PathType Leaf
    $hash = Get-Hash $from
    if ($existed -and (Get-Hash $to) -eq $hash) { continue }
    $need += (Get-Item -LiteralPath $from).Length
    if ($existed) { $need += (Get-Item -LiteralPath $to).Length }
    $changes += @{ To = $item.To; From = $from; Hash = $hash; Existed = [bool]$existed }
}
if (!$changes) { Write-Host '目标目录已是这个版本。'; return }

$running = Get-Running $exe
if ($Preview) {
    foreach ($change in $changes) {
        $kind = if ($change.Existed) { '更新' } else { '新增' }
        Write-Host "$kind $($change.To)"
    }
    if ($running) { Write-Host '需要退出正在运行的主程序。' } else { Write-Host '主程序没有运行。' }
}
Assert-WorkbenchFree $changes
if (!$running -and (Test-Locked $exe)) { throw "$exe 正被占用，可能是以管理员身份运行的实例。请先退出它。" }
$drive = New-Object IO.DriveInfo([IO.Path]::GetPathRoot($Target))
if ($drive.AvailableFreeSpace -lt $need) { throw "磁盘空间不足，需要约 $([Math]::Ceiling($need / 1MB)) MB。" }
if ($Preview) { return }

# 暂存新版和当前版本，并按内容核对。上一次安装留下的副本到程序退出后才替换。
New-Item -ItemType Directory -Force $work | Out-Null
foreach ($folder in $staged, $keeping) {
    if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
    New-Item -ItemType Directory -Force $folder | Out-Null
}
foreach ($change in $changes) {
    $copy = Join-Path $staged $change.To
    New-Item -ItemType Directory -Force (Split-Path $copy) | Out-Null
    Copy-Item -LiteralPath $change.From -Destination $copy
    if ((Get-Hash $copy) -ne $change.Hash) { throw "暂存的文件与来源不一致：$($change.To)" }
    if ($change.Existed) {
        $keep = Join-Path $keeping $change.To
        New-Item -ItemType Directory -Force (Split-Path $keep) | Out-Null
        Copy-Item -LiteralPath (Join-Path $Target $change.To) -Destination $keep
        Sync-File $keep
        $change.Old = Get-Hash (Join-Path $Target $change.To)
        if ((Get-Hash $keep) -ne $change.Old) { throw "上一版副本不一致：$($change.To)" }
    }
}

$wasRunning = [bool](Get-Running $exe)
Stop-App

$broken = $false
try {
    Wait-Unlocked $changes
    if (Test-Path -LiteralPath $journal) { Remove-Item -LiteralPath $journal }
    if (Test-Path -LiteralPath $previous) { Remove-Item -LiteralPath $previous -Recurse -Force }
    Rename-Item -LiteralPath $keeping 'old'
    Write-Journal 'replacing' $changes
    try {
        foreach ($change in $changes) {
            $to = Join-Path $Target $change.To
            New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
            Copy-Item -LiteralPath (Join-Path $staged $change.To) -Destination $to -Force
            Sync-File $to
            if ((Get-Hash $to) -ne $change.Hash) { throw "写入后内容不对：$($change.To)" }
        }
        $result = Start-Checked
        if ($result -ne 'ok') {
            if ($result -eq 'hung') {
                # 只结束本脚本刚启动、始终没有准备好的新版。
                Get-Running $exe | Stop-Process -Force
                Get-Running $exe | Wait-Process -Timeout 10
            }
            throw '新版没有正常启动（另一个位置的 SeedToolBox 正在运行时也会这样）'
        }
    }
    catch {
        $why = $_.Exception.Message
        try { Restore-Previous $changes }
        catch {
            $broken = $true
            throw "安装失败：$why。换回原样也没有完成：$($_.Exception.Message)请处理后运行 install.ps1 -Rollback，在此之前不要启动程序。"
        }
        Remove-Item -LiteralPath $journal
        throw "安装失败，已换回原样：$why"
    }
}
catch {
    if ($wasRunning -and !$broken -and (Test-Path -LiteralPath $exe)) { Start-Installed }
    throw
}
Write-Journal 'done' $changes
Remove-Item -LiteralPath $staged -Recurse -Force
Write-Host "已安装到 $Target（上一版可用 -Rollback 换回）"
