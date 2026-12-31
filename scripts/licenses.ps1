# 汇总主程序链接的 Rust 依赖的许可证，写到 assets\THIRD-PARTY-LICENSES.txt。改了依赖后重新运行并提交。
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$json = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc
if ($LASTEXITCODE) { throw 'cargo metadata 失败' }
$packages = ($json -join "`n" | ConvertFrom-Json).packages |
    Where-Object { $_.name -ne 'seedtoolbox-rs' } | Sort-Object name, version

$list = New-Object Collections.Generic.List[string]
$texts = [ordered]@{}
$without = 0
foreach ($package in $packages) {
    $id = "$($package.name) $($package.version)"
    $list.Add("$id | $($package.license) | $($package.repository)")
    $dir = Split-Path $package.manifest_path
    # git 依赖的许可证常放在仓库根目录。
    do {
        $files = @(Get-ChildItem -LiteralPath $dir -File |
            Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' -and $_.Extension -ne '.rs' } |
            Sort-Object Name)
        $dir = Split-Path $dir
    } while (!$files -and $dir -match '\\git\\checkouts\\[^\\]+\\')
    if (!$files) { $without++ }
    foreach ($file in $files) {
        $text = [IO.File]::ReadAllText($file.FullName).Replace("`r`n", "`n").Trim()
        if (!$text) { continue }
        if (!$texts.Contains($text)) { $texts[$text] = New-Object Collections.Generic.List[string] }
        $texts[$text].Add($id)
    }
}

$out = New-Object Text.StringBuilder
[void]$out.Append("SeedToolBox 链接的第三方 Rust 包（由 scripts\licenses.ps1 生成）`n`n")
[void]$out.Append("名称 版本 | 许可证 | 源码`n$($list -join "`n")`n")
foreach ($text in $texts.Keys) {
    [void]$out.Append("`n$('=' * 78)`n$(($texts[$text] | Select-Object -Unique) -join ', ')`n$('-' * 78)`n$text`n")
}
[IO.File]::WriteAllText("$PWD\assets\THIRD-PARTY-LICENSES.txt", $out.ToString().Replace("`n", "`r`n"))
Write-Host "$($packages.Count) 个包，$($texts.Count) 份许可证文本；$without 个包没有附带许可证文件，只列出名称和许可证标识。"
