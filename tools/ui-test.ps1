# UI 交互验证脚本：滚轮回到底部 / 按钮 / 插件页截图。
# 用法：powershell -File tools\ui-test.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target\debug\openqq-rs.exe'
$shot = {
    param($out)
    Add-Type -AssemblyName System.Windows.Forms,System.Drawing
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    Write-Output "saved $out"
}

# user32：滚轮 / 前台窗口 / 光标
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class U32 {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
}
'@

# 1) mock 服务端
$mock = Start-Process node -ArgumentList "`"$root\tools\mock-onebot.cjs`"" -RedirectStandardOutput "$root\tools\mock.log" -RedirectStandardError "$root\tools\mock.err" -PassThru -WindowStyle Hidden
if (-not $mock) { $mock = Get-Process node -ErrorAction SilentlyContinue | Select-Object -First 1 }
Start-Sleep -Seconds 1

# 2) 启动程序（消息页 + 自动连接 mock）
$env:OPENQQ_WS_URL = 'ws://127.0.0.1:18080'
$env:OPENQQ_PAGE = 'messages'
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 16

# 3) 消息页截图（含插件自动回复）
& $shot "$root\shot-messages.png"

# 4) 滚轮上滚 → 应出现「回到底部」按钮与滚动条指示
#    （窗口按默认位置打开，取屏幕偏左上一点确保落在消息区内）
[U32]::SetCursorPos(480, 400) | Out-Null
1..20 | ForEach-Object { [U32]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40 }
Start-Sleep -Seconds 1
& $shot "$root\shot-scrolled.png"

# 5) 按 End 键 → 回到底部
[U32]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 500
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.SendKeys]::SendWait('{END}')
Start-Sleep -Seconds 1
& $shot "$root\shot-jumped.png"

# 6) 插件页截图（第二次启动）
Stop-Process -Id $p.Id -Force
Start-Sleep -Seconds 1
$env:OPENQQ_PAGE = 'plugins'
$p2 = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 4
& $shot "$root\shot-plugins.png"
Stop-Process -Id $p2.Id -Force

if ($mock) { Stop-Process -Id $mock.Id -Force -ErrorAction SilentlyContinue }
Write-Output '--- mock.log ---'
Get-Content "$root\tools\mock.log" -Tail 30
