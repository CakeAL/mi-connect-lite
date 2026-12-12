$ErrorActionPreference = "Continue"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class ClickB {
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
}
"@
# 面板 hwnd=198208 在 (40,40)，链接约在窗口内 (560,150) 物理
$x = 40 + 560; $y = 40 + 150
[ClickB]::SetCursorPos($x, $y) | Out-Null
Start-Sleep -Milliseconds 300
[ClickB]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 100
[ClickB]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
Write-Output ("clicked " + $x + "," + $y)
Start-Sleep -Seconds 3
$p = Get-Process mcl-desktop-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if ($p) {
  $p.Refresh()
  Write-Output ("app alive=" + (-not $p.HasExited))
} else {
  Write-Output "app CRASHED"
}