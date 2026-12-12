$ErrorActionPreference = "Continue"
Add-Type @"
using System.Runtime.InteropServices;
public class DpiM { [DllImport("shcore.dll")] public static extern int SetProcessDpiAwareness(int v); }
"@
[DpiM]::SetProcessDpiAwareness(2) | Out-Null
$exe = "C:\mcl-target\release\mcl-desktop-gpui.exe"
$wd = Split-Path $exe
$p = Start-Process -FilePath $exe -WorkingDirectory $wd -PassThru
Start-Sleep -Seconds 7
$gp = Get-Process mcl-desktop-gpui | Select-Object -First 1
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class WinM {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public static IntPtr H; public static RECT R;
  public static void Find(uint target) {
    EnumWindows((h, l) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid == target) {
        var c = new StringBuilder(64); GetClassNameW(h, c, 64);
        if (c.ToString() == "Zed::Window") { H = h; GetWindowRect(h, out R); return false; }
      }
      return true;
    }, IntPtr.Zero);
  }
}
"@
[WinM]::Find([uint32]$gp.Id)
$h = [WinM]::H
[void][WinM]::ShowWindow($h, 8)
[void][WinM]::SetWindowPos($h, [IntPtr](-1), 40, 40, 0, 0, 0x0041)
[void][WinM]::SetForegroundWindow($h)
Start-Sleep -Milliseconds 1000
[void][WinM]::GetWindowRect($h, [ref][WinM]::R)
$L = [WinM]::R.Left; $T = [WinM]::R.Top
Write-Output ("panel at {0},{1}" -f $L, $T)
# 「更改目录」链接位于目录行右侧：客户区约 (620, 175) 物理
$cx = $L + 620; $cy = $T + 175
[WinM]::SetCursorPos($cx, $cy) | Out-Null
Start-Sleep -Milliseconds 300
[WinM]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 100
[WinM]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
Write-Output "clicked pick link"
Start-Sleep -Seconds 4
$p.Refresh()
$alive = -not $p.HasExited
Write-Output ("[after pick click] alive={0}" -f $alive)
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap(786, 1135)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen((New-Object System.Drawing.Point($L, $T)), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size(786, 1135)))
$bmp.Save("C:\mcl-target\pick-test.png", [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
Write-Output "captured"