#Requires -Version 5.1
<#
  一键出包：release 编译 → 便携 zip + 安装包 exe + 校验和
  用法：powershell -File packaging\build-release.ps1 [-Version 0.1.0] [-SkipBuild]
#>
param(
    [string]$Version = "0.1.0",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# ---- 环境：把 rc.exe 拉进 PATH，否则 exe 会静默没有图标 ----
$kits = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($kits) { $env:PATH = (Join-Path $kits.FullName "x64") + ";" + $env:PATH }

$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
if (-not (Test-Path $cargo)) { throw "找不到 cargo：$cargo" }

# ---- 1. 主程序 release ----
if (-not $SkipBuild) {
    Write-Host "[1/4] cargo build --release"
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "release 编译失败" }
}

# ---- 2. 组装载荷目录（安装器会把它整个嵌进去） ----
Write-Host "[2/4] 组装 dist\pkg"
$dist = Join-Path $root "dist"
$pkg = Join-Path $dist "pkg"
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
New-Item -ItemType Directory -Path $pkg -Force | Out-Null
Copy-Item "target\release\openqq-rs.exe" $pkg
Copy-Item "target\release\native" $pkg -Recurse
Copy-Item "settings.example.json", "README.md", "LICENSE", "NOTICE" $pkg
Copy-Item "packaging\快速开始.txt" $pkg

# ---- 3. 编译安装器（载荷在编译期 include_bytes 进去） ----
Write-Host "[3/4] 编译安装器"
Push-Location "packaging\installer"
& $cargo build --release
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { throw "安装器编译失败" }

# ---- 4. 出包 ----
Write-Host "[4/4] 打 zip + 收安装包 + 校验和"
$stage = Join-Path $dist "OpenQQ-rs-$Version-win64"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item "$pkg\*" $stage -Recurse
Compress-Archive -Path $stage -DestinationPath (Join-Path $dist "OpenQQ-rs-$Version-win64-portable.zip") -CompressionLevel Optimal -Force
Copy-Item "packaging\installer\target\release\openqq-rs-setup.exe" (Join-Path $dist "OpenQQ-rs-Setup-$Version.exe") -Force

Get-ChildItem $dist -File | Where-Object { $_.Extension -in ".zip", ".exe" } | ForEach-Object {
    $h = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
    "$h  $($_.Name)"
} | Set-Content (Join-Path $dist "SHA256SUMS.txt") -Encoding ascii

Get-ChildItem $dist -File | Select-Object Name, @{ n = "MB"; e = { [math]::Round($_.Length / 1MB, 2) } }
Write-Host "完成：$dist"
