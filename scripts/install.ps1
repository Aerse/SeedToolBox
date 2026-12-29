# Installs the release build into a folder. The Data folder there is never touched.
# Run `cargo build --release` first.
param([string]$Target = 'E:\SeedToolBox')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$build = Join-Path $root 'target\release'
$exe = Join-Path $Target 'SeedToolBox.exe'

# Only the installed main program is stopped; the workbench keeps running.
$running = Get-Process SeedToolBox -ErrorAction SilentlyContinue | Where-Object Path -eq $exe
if ($running) {
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10
}

New-Item -ItemType Directory -Force (Join-Path $Target 'Ocr') | Out-Null
# Windows may hold the file for a moment after the process is gone.
foreach ($try in 1..20) {
    try { Copy-Item (Join-Path $build 'seedtoolbox-rs.exe') $exe -Force; break }
    catch { if ($try -eq 20) { throw }; Start-Sleep -Milliseconds 500 }
}
foreach ($file in 'det.onnx', 'rec.onnx', 'keys.txt', 'onnxruntime.dll') {
    $from = Join-Path $root "assets\ocr\$file"
    $to = Join-Path $Target "Ocr\$file"
    # A running workbench may hold these open; skip the ones that did not change.
    if (!(Test-Path $to) -or (Get-Item $from).Length -ne (Get-Item $to).Length) { Copy-Item $from $to -Force }
}
foreach ($file in 'conpty.dll', 'OpenConsole.exe') {
    $from = Join-Path $root "assets\conpty\$file"
    $to = Join-Path $Target $file
    if (!(Test-Path $to) -or (Get-FileHash $from).Hash -ne (Get-FileHash $to).Hash) { Copy-Item $from $to -Force }
}
Copy-Item (Join-Path $root 'assets\conpty\LICENSE.txt') (Join-Path $Target 'ConPty-LICENSE.txt') -Force
Start-Process explorer.exe "`"$exe`""
Write-Host "Installed to $Target"
