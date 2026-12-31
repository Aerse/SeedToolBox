# 提交或安装前的全部本地检查。只写构建缓存和临时目录，不安装、不发布。
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)

function Step($name, [scriptblock]$run) {
    Write-Host "== $name"
    $global:LASTEXITCODE = 0
    & $run
    if ($LASTEXITCODE -ne 0) { Write-Host "失败：$name（退出码 $LASTEXITCODE）"; exit 1 }
}

Step '格式' { cargo fmt --check }
Step '测试' { cargo test --locked }
Step 'Clippy' { cargo clippy --locked --all-targets }
Step '发布构建' { cargo build --locked --release }
Step '安装脚本演练' { powershell -NoProfile -ExecutionPolicy Bypass -File scripts\test-install.ps1 }
Step '空白字符' { git diff --check }
Write-Host '全部通过。'
