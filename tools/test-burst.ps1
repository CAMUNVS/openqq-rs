$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
Get-Process openqq-rs -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item frames.log -ErrorAction SilentlyContinue
Remove-Item cpui-trace.log -ErrorAction SilentlyContinue
$env:OPENQQ_WS_URL = "ws://127.0.0.1:18080"; $env:OPENQQ_PAGE = "persona"; $env:OPENQQ_FPS = "1"; $env:OPENQQ_TRACE = "1"
$p = Start-Process target\debug\openqq-rs.exe -PassThru
Start-Sleep 3

Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class U32f {
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public static int[] GetRect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new int[]{r.L, r.T, r.R, r.B}; }
}
"@
$r4 = [U32f]::GetRect($p.MainWindowHandle)
[int]$WL = $r4[0]; [int]$WT = $r4[1]; [int]$WR = $r4[2]; [int]$WB = $r4[3]
[int]$WW = $WR - $WL; [int]$WH = $WB - $WT
[U32f]::SetForegroundWindow($p.MainWindowHandle) | Out-Null

function Shot($name) {
    $bmp = New-Object System.Drawing.Bitmap([int]$script:WW, [int]$script:WH)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen([int]$script:WL, [int]$script:WT, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path $script:root $name))
    $g.Dispose(); $bmp.Dispose()
}
function Click($x, $y) {
    [U32f]::SetCursorPos([int]($script:WL + $x), [int]($script:WT + $y)) | Out-Null
    Start-Sleep -Milliseconds 80
    [U32f]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
    [U32f]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
    Start-Sleep -Milliseconds 120
}

# 人格页大输入框（窗口中部）—— 焦点
Click 700 500
Start-Sleep -Milliseconds 300
Shot "burst-focus.png"

# 快速连打：每 300ms 一串 8 个字符（模拟快速打字/输入法上屏）
foreach ($i in 1..5) {
    [System.Windows.Forms.SendKeys]::SendWait("abcdefgh")
    Start-Sleep -Milliseconds 300
}
Start-Sleep -Milliseconds 400
Copy-Item frames.log burst-typing.txt
Shot "burst-after.png"
"===== burst typing frames (persona textarea) ====="
Get-Content burst-typing.txt
"===== cpui stage trace ====="
Get-Content cpui-trace.log