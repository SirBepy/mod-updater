# Drives a running mod-updater.exe from outside, for smoke tests.
#
#   tray-drive.ps1 -Action left                  # same as left-clicking the tray icon
#   tray-drive.ps1 -Action menu -Out menu.png    # open the right-click menu, capture it, close it
#   tray-drive.ps1 -Action quit                  # post WM_CLOSE to the hidden window
#
# The tray callback message is WM_APP+1 and carries the mouse message in lParam, so
# posting it is equivalent to the shell reporting a click. The menu is captured with
# PrintWindow on the menu's own window: nothing else on the desktop is read.
param(
    [Parameter(Mandatory)][ValidateSet('left', 'menu', 'quit')][string]$Action,
    [string]$Out = "$PWD\menu.png"
)

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class U32 {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    // FindWindow did not see this hidden window from a PowerShell tool session, EnumWindows does.
    public static IntPtr FindByClass(string cls) {
        IntPtr hit = IntPtr.Zero;
        EnumWindows((h, l) => {
            var sb = new StringBuilder(64); GetClassNameW(h, sb, 64);
            if (sb.ToString() == cls) { hit = h; return false; }
            return true;
        }, IntPtr.Zero);
        return hit;
    }
    public static List<IntPtr> MenusOf(uint pid) {
        var found = new List<IntPtr>();
        EnumWindows((h, l) => {
            uint p; GetWindowThreadProcessId(h, out p);
            var sb = new StringBuilder(64); GetClassNameW(h, sb, 64);
            if (p == pid && sb.ToString() == "#32768") found.Add(h);
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

$WM_APP_TRAY = 0x8001
$hwnd = [U32]::FindByClass('ModUpdaterWnd')
if ($hwnd -eq [IntPtr]::Zero) { throw 'mod-updater is not running' }
$pid_ = 0; [void][U32]::GetWindowThreadProcessId($hwnd, [ref]$pid_)

switch ($Action) {
    'left' { [void][U32]::PostMessageW($hwnd, $WM_APP_TRAY, [IntPtr]1, [IntPtr]0x202) }
    'quit' { [void][U32]::PostMessageW($hwnd, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    'menu' {
        [void][U32]::PostMessageW($hwnd, $WM_APP_TRAY, [IntPtr]1, [IntPtr]0x205)
        $menus = @()
        for ($i = 0; $i -lt 30 -and $menus.Count -eq 0; $i++) {
            Start-Sleep -Milliseconds 100
            $menus = [U32]::MenusOf([uint32]$pid_)
        }
        if ($menus.Count -eq 0) { throw 'menu window did not appear' }
        Start-Sleep -Milliseconds 300
        $m = $menus[0]
        $r = New-Object U32+RECT
        [void][U32]::GetWindowRect($m, [ref]$r)
        $w = $r.R - $r.L; $h = $r.B - $r.T
        $bmp = New-Object System.Drawing.Bitmap $w, $h
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $hdc = $g.GetHdc()
        [void][U32]::PrintWindow($m, $hdc, 2)
        $g.ReleaseHdc($hdc); $g.Dispose()
        $bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        # WM_CANCELMODE ends the menu's modal loop.
        [void][U32]::SendMessageW($hwnd, 0x1F, [IntPtr]::Zero, [IntPtr]::Zero)
        Write-Output "saved $Out (${w}x${h})"
    }
}
