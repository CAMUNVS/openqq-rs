#Requires -Version 5.1
<#
  下载 RustQQ 内置协议端运行时：NapCat（Windows Node 包）与 SnowLuma（win-x64）。
  默认走 ghproxy.net 镜像，失败再直连 GitHub。下载后强制校验 SHA-256。
  用法：powershell -File packaging\runtime\fetch-runtimes.ps1
#>
param()

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$items = @(
    @{
        Name = "napcat-v4.18.41.zip"
        Url  = "https://github.com/Applepinea/NapCatQQ/releases/download/v4.18.41/v4.18.41-NapCat.Shell.Windows.Node.zip"
        Sha  = "51fbb10e7bcd56b0c2a6de86c37811e7518330e48a137ac689ab1e4d8627d3f0"
        Size = 124089498
    },
    @{
        Name = "snowluma-v2.4.2.zip"
        Url  = "https://github.com/TomyJan/SnowLuma/releases/download/v2.4.2/SnowLuma-v2.4.2-win-x64.zip"
        Sha  = "0912926c5e73260f35b000278a8658493fc9452f36782c32fa86f0e825bad81a"
        Size = 43361462
    }
)

function Get-Sha256([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $fs = [IO.File]::OpenRead($Path)
    try {
        return ([BitConverter]::ToString($sha.ComputeHash($fs)) -replace '-', '').ToLower()
    } finally {
        $fs.Dispose()
    }
}

foreach ($item in $items) {
    $target = Join-Path $here $item.Name
    if ((Test-Path $target) -and (Get-Sha256 $target) -eq $item.Sha) {
        Write-Host "已存在：$($item.Name)"
        continue
    }
    $part = "$target.part"
    if (Test-Path $part) { Remove-Item $part -Force }

    $mirrors = @(
        "https://ghproxy.net/$($item.Url)",
        $item.Url
    )
    $ok = $false
    foreach ($url in $mirrors) {
        Write-Host "下载：$($item.Name) <- $url"
        # curl.exe 支持断点续传；失败就换下一个源
        & curl.exe -sS -L --http1.1 -C - --retry 4 --retry-delay 3 --max-time 900 -o $part $url
        if ($LASTEXITCODE -eq 0 -and (Test-Path $part) -and (Get-Sha256 $part) -eq $item.Sha) {
            $ok = $true
            break
        }
        Write-Warning "源失败或校验不匹配，换下一个"
    }
    if (-not $ok) {
        throw "下载失败：$($item.Name)。请手动放到 packaging\runtime\，SHA-256 必须匹配 $($item.Sha)。"
    }
    Move-Item -Force $part $target
    Write-Host "完成：$($item.Name)（$([math]::Round((Get-Item $target).Length / 1MB, 1)) MB）"
}
