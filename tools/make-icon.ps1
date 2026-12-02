# 从一张方形源 PNG 生成应用图标素材：
#   assets/icon-256.rgba  —— 256x256 原始 RGBA，运行时窗口图标（include_bytes 嵌入）
#   assets/app.ico        —— 多尺寸 ICO（16/32/48/64/128/256），嵌入 exe 资源
# 用法：powershell -File tools\make-icon.ps1 -Src <方形源图.png>
param([string]$Src = "")

$root = Split-Path -Parent $PSScriptRoot
if (-not $Src) {
    Write-Error "缺少源图。用法：powershell -File tools\make-icon.ps1 -Src <方形源图.png>"
    exit 1
}
if (-not (Test-Path $Src)) { Write-Error "源图不存在：$Src"; exit 1 }
$src = (Resolve-Path $Src).Path
$assets = Join-Path $root "assets"
if (-not (Test-Path $assets)) { New-Item -ItemType Directory -Path $assets | Out-Null }

Add-Type -AssemblyName System.Drawing
$img = [System.Drawing.Image]::FromFile($src)
Write-Output "source: $($img.Width)x$($img.Height)"

function New-Resized($img, $size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.DrawImage($img, 0, 0, $size, $size)
    $g.Dispose()
    return $bmp
}

# 1) 256x256 原始 RGBA（运行时窗口图标）
$bmp256 = New-Resized $img 256
$rect = New-Object System.Drawing.Rectangle(0, 0, 256, 256)
$data = $bmp256.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$buf = New-Object byte[] (256 * 256 * 4)
[System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $buf, 0, $buf.Length)
$bmp256.UnlockBits($data)
# BGRA -> RGBA
for ($i = 0; $i -lt $buf.Length; $i += 4) {
    $b = $buf[$i]; $buf[$i] = $buf[$i + 2]; $buf[$i + 2] = $b
}
[IO.File]::WriteAllBytes((Join-Path $assets "icon-256.rgba"), $buf)
Write-Output "wrote icon-256.rgba ($($buf.Length) bytes)"

# 2) 多尺寸 ICO（PNG 压缩条目，Vista+ 兼容）
$sizes = @(16, 32, 48, 64, 128, 256)
$pngBlobs = @()
foreach ($s in $sizes) {
    $bmp = New-Resized $img $s
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngBlobs += ,@($s, $ms.ToArray())
    $ms.Dispose()
    $bmp.Dispose()
}
$count = $pngBlobs.Count
$msIco = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($msIco)
$bw.Write([uint16]0)      # reserved
$bw.Write([uint16]1)      # type: icon
$bw.Write([uint16]$count) # count
$offset = 6 + 16 * $count
foreach ($entry in $pngBlobs) {
    $s = $entry[0]; $blob = $entry[1]
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))  # width
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))  # height
    $bw.Write([byte]0)    # colors
    $bw.Write([byte]0)    # reserved
    $bw.Write([uint16]1)  # planes
    $bw.Write([uint16]32) # bpp
    $bw.Write([uint32]$blob.Length)
    $bw.Write([uint32]$offset)
    $offset += $blob.Length
}
foreach ($entry in $pngBlobs) { $bw.Write($entry[1]) }
$bw.Flush()
[IO.File]::WriteAllBytes((Join-Path $assets "app.ico"), $msIco.ToArray())
$bw.Dispose(); $msIco.Dispose()
Write-Output "wrote app.ico ($count sizes)"
$img.Dispose()
