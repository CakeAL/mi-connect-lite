$ErrorActionPreference = "Continue"
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class WC {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  public static IntPtr H;
  public static void Find(uint target) {
    EnumWindows((h, l) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid == target) {
        var c = new StringBuilder(64); GetClassNameW(h, c, 64);
        if (c.ToString() == "Zed::Window") { H = h; return false; }
      }
      return true;
    }, IntPtr.Zero);
  }
}
"@
$gp = Get-Process mcl-desktop-gpui | Select-Object -First 1
[WC]::Find([uint32]$gp.Id)
$h = [WC]::H
[void][WC]::ShowWindow($h, 8)
[void][WC]::SetForegroundWindow($h)
Start-Sleep -Milliseconds 800
Write-Output ("panel hwnd=" + $h)