$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
Get-Process openqq-rs -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item frames.log -ErrorAction SilentlyContinue
Remove-Item cpui-trace.log -ErrorAction SilentlyContinue
$env:OPENQQ_WS_URL = "ws://127.0.0.1:18080"; $env:OPENQQ_PAGE = "settings"; $env:OPENQQ_FPS = "1"; $env:OPENQQ_TRACE = "1"
$p = Start-Process target\debug\openqq-rs.exe -PassThru
Start-Sleep 3

Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class U32e {
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public static int[] GetRect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new int[]{r.L, r.T, r.R, r.B}; }
}
"@
$r4 = [U32e]::GetRect($p.MainWindowHandle)
[int]$WL = $r4[0]; [int]$WT = $r4[1]; [int]$WR = $r4[2]; [int]$WB = $r4[3]
[int]$WW = $WR - $WL; [int]$WH = $WB - $WT
[U32e]::SetForegroundWindow($p.MainWindowHandle) | Out-Null

function Shot($name) {
    $bmp = New-Object System.Drawing.Bitmap([int]$script:WW, [int]$script:WH)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen([int]$script:WL, [int]$script:WT, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path $script:root $name))
    $g.Dispose(); $bmp.Dispose()
}

function Click($x, $y) {
    [U32e]::SetCursorPos([int]($script:WL + $x), [int]($script:WT + $y)) | Out-Null
    Start-Sleep -Milliseconds 80
    [U32e]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
    [U32e]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
    Start-Sleep -Milliseconds 120
}

Shot "type-before.png"

# 点击设置页顶部输入框（窗口相对 640,210 附近）
Click 640 200
Start-Sleep -Milliseconds 300
Shot "type-focus.png"

# 人类节奏打字：单键 400ms 间隔
foreach ($ch in @('a','b','c','d','e','f','g','h')) {
    [System.Windows.Forms.SendKeys]::SendWait($ch)
    Start-Sleep -Milliseconds 400
}
Start-Sleep -Milliseconds 600
Copy-Item frames.log type-single.txt
Shot "type-after.png"
"===== per-keystroke frames (settings input, 1 key/400ms) ====="
Get-Content type-single.txt
"===== cpui stage trace ====="
Get-Content cpui-trace.log