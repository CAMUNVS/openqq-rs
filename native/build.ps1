#Requires -Version 5.1
<#
  构建 native/（0.4 M2 起）。
  用法：powershell -File native\build.ps1 [-Config Release]
  产物：native\bin\qqbridge-hook.dll
#>
param(
    [ValidateSet("Debug", "Release")][string]$Config = "Release"
)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot

# cmake 不一定在 PATH 里（winget 装到 Packages 目录时不给 PATH 加符号链接），按顺序找。
$cmake = $null
foreach ($c in @(
        "C:\Program Files\CMake\bin\cmake.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\CMake\bin\cmake.exe")
    )) {
    if (Test-Path $c) { $cmake = $c; break }
}
if (-not $cmake) {
    $cmake = (Get-ChildItem (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages") -Filter cmake.exe -Recurse -ErrorAction SilentlyContinue |
        Select-Object -First 1).FullName
}
if (-not $cmake) { throw "找不到 cmake.exe：装 CMake（winget install Kitware.CMake）或手动指定路径" }

$build = Join-Path $here "build"
Write-Host "[1/2] cmake configure"
& $cmake -S $here -B $build -G "Visual Studio 17 2022" -A x64
if ($LASTEXITCODE -ne 0) { throw "cmake configure 失败" }

Write-Host "[2/2] cmake build ($Config)"
& $cmake --build $build --config $Config --parallel
if ($LASTEXITCODE -ne 0) { throw "cmake build 失败" }

$dll = Join-Path $here "bin\qqbridge-hook.dll"
if (-not (Test-Path $dll)) { throw "构建完成但没找到 $dll" }
$size = [math]::Round((Get-Item $dll).Length / 1KB, 1)
Write-Host "完成：$dll（$size KB）"
