$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
Get-Process openqq-rs -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item frames.log -ErrorAction SilentlyContinue
Remove-Item cpui-trace.log -ErrorAction SilentlyContinue
$env:OPENQQ_WS_URL = "ws://127.0.0.1:18080"; $env:OPENQQ_PAGE = "persona"; $env:OPENQQ_FPS = "2"; $env:OPENQQ_TRACE = "1"
$p = Start-Process target\debug\openqq-rs.exe -PassThru
Start-Sleep 3

Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class U32g {
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public static int[] GetRect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new int[]{r.L, r.T, r.R, r.B}; }
}
"@
$r4 = [U32g]::GetRect($p.MainWindowHandle)
[int]$WL = $r4[0]; [int]$WT = $r4[1]
[U32g]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
function Click($x, $y) {
    [U32g]::SetCursorPos([int]($script:WL + $x), [int]($script:WT + $y)) | Out-Null
    Start-Sleep -Milliseconds 80
    [U32g]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
    [U32g]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) | Out-Null
}

# 预热一次点击（排除首帧影响）
Click 78 98
Start-Sleep -Milliseconds 1500
Copy-Item frames.log sw-warm.txt
# 切页 4 次：消息(98) <-> 人格(205)，每次间隔 1.2s 让动画跑完
Click 78 205; Start-Sleep -Milliseconds 1200
Click 78 98;  Start-Sleep -Milliseconds 1200
Click 78 205; Start-Sleep -Milliseconds 1200
Click 78 98;  Start-Sleep -Milliseconds 800
Copy-Item frames.log sw-after.txt
"===== switch frames (every gap in ms) ====="
Get-Content sw-after.txt
"===== cpui trace (slow only) ====="
Get-Content cpui-trace.log