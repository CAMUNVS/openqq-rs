$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
Get-Process openqq-rs -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item frames.log -ErrorAction SilentlyContinue
$env:OPENQQ_WS_URL = "ws://127.0.0.1:18080"; $env:OPENQQ_PAGE = "persona"; $env:OPENQQ_FPS = "1"
$p = Start-Process target\debug\openqq-rs.exe -PassThru
Start-Sleep 3

Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class U32 {
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
}
"@
$rect = New-Object U32+RECT
[U32]::GetWindowRect($p.MainWindowHandle, [ref]$rect) | Out-Null
[U32]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
$cx = [int](($rect.L + $rect.R) / 2); $cy = [int](($rect.T + $rect.B) / 2)
[System.Windows.Forms.Cursor]::Position = New-Object System.Drawing.Point($cx, $cy)

function Wheel([uint32]$delta) {
    [U32]::mouse_event(0x0800, 0, 0, $delta, [UIntPtr]::Zero) | Out-Null
    Start-Sleep -Milliseconds 50
}

# 预热：向上滚 5 格（人格页内容长，有得滚）
1..5 | ForEach-Object { Wheel ([uint32]4294967176) }
Start-Sleep -Milliseconds 500
Copy-Item frames.log e2-warm.txt
# 空闲 3 秒（触发呈现缓冲释放）
Start-Sleep -Seconds 3
# 空闲后恢复：连续向下滚 8 格
1..8 | ForEach-Object { Wheel 120 }
Start-Sleep -Milliseconds 600
Copy-Item frames.log e2-idle.txt
"===== warm ====="
Get-Content e2-warm.txt
"===== after 3s idle, wheel x8 ====="
Get-Content e2-idle.txt