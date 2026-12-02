# Drives a running mod-updater.exe from outside, for smoke tests.
#
#   tray-drive.ps1 -Action left                  # same as left-clicking the tray icon
#   tray-drive.ps1 -Action menu -Out menu.png    # open the right-click menu, capture it, close it
#   tray-drive.ps1 -Action quit                  # post WM_CLOSE to the hidden window
#
# The tray callback message is WM_APP+1 and carries the mouse message in lParam, so
# posting it is equivalent to the shell reporting a click. The menu is captured with
# PrintWindow on the menu's own window: nothing else on the desktop is read.
#   tray-drive.ps1 -Action dialog -Out d.png     # capture the folder picker / message box
#
# -ProcessId picks one instance when several run (each MOD_UPDATER_HOME gets its own).
param(
    [Parameter(Mandatory)][ValidateSet('left', 'menu', 'dialog', 'quit')][string]$Action,
    [string]$Out = "$PWD\menu.png",
    [int]$ProcessId = 0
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
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    // FindWindow did not see this hidden window from a PowerShell tool session, EnumWindows does.
    public static List<IntPtr> Find(string cls, uint pid, bool visibleOnly) {
        var found = new List<IntPtr>();
        EnumWindows((h, l) => {
            uint p; GetWindowThreadProcessId(h, out p);
            var sb = new StringBuilder(64); GetClassNameW(h, sb, 64);
            if ((pid == 0 || p == pid) && sb.ToString() == cls && (!visibleOnly || IsWindowVisible(h))) found.Add(h);
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

$WM_APP_TRAY = 0x8001
$windows = [U32]::Find('ModUpdaterWnd', [uint32]$ProcessId, $false)
if ($windows.Count -eq 0) { throw 'mod-updater is not running' }
if ($windows.Count -gt 1) { throw 'several instances are running: pass -ProcessId' }
$hwnd = $windows[0]
$pid_ = 0; [void][U32]::GetWindowThreadProcessId($hwnd, [ref]$pid_)

# PrintWindow on one of our own windows: nothing else on the desktop is read.
function Save-Window([IntPtr]$h, [string]$path) {
    $r = New-Object U32+RECT
    [void][U32]::GetWindowRect($h, [ref]$r)
    $w = $r.R - $r.L; $ht = $r.B - $r.T
    $bmp = New-Object System.Drawing.Bitmap $w, $ht
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    [void][U32]::PrintWindow($h, $hdc, 2)
    $g.ReleaseHdc($hdc); $g.Dispose()
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Output "saved $path (${w}x${ht})"
}

switch ($Action) {
    'dialog' {
        $d = [U32]::Find('#32770', [uint32]$pid_, $true)
        if ($d.Count -eq 0) { throw 'no dialog is open' }
        Save-Window $d[0] $Out
    }
    'left' { [void][U32]::PostMessageW($hwnd, $WM_APP_TRAY, [IntPtr]1, [IntPtr]0x202) }
    'quit' { [void][U32]::PostMessageW($hwnd, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    'menu' {
        [void][U32]::PostMessageW($hwnd, $WM_APP_TRAY, [IntPtr]1, [IntPtr]0x205)
        $menus = @()
        for ($i = 0; $i -lt 30 -and $menus.Count -eq 0; $i++) {
            Start-Sleep -Milliseconds 100
            $menus = [U32]::Find('#32768', [uint32]$pid_, $true)
        }
        if ($menus.Count -eq 0) { throw 'menu window did not appear' }
        Start-Sleep -Milliseconds 300
        Save-Window $menus[0] $Out
        # WM_CANCELMODE ends the menu's modal loop.
        [void][U32]::SendMessageW($hwnd, 0x1F, [IntPtr]::Zero, [IntPtr]::Zero)
    }
}
