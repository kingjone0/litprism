param([int]$WindowPid, [string]$OutputFile, [int]$ExpectCaption)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WindowProbe {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int left,top,right,bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int x,y; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref Point p);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
}
'@
$handle = (Get-Process -Id $WindowPid).MainWindowHandle
$rect = [WindowProbe+Rect]::new()
$point = [WindowProbe+Point]::new()
if (!$handle -or ![WindowProbe]::GetWindowRect($handle, [ref]$rect) -or
    ![WindowProbe]::ClientToScreen($handle, [ref]$point)) { throw 'Cannot measure the desktop window' }
$top = $point.y - $rect.top
$left = $point.x - $rect.left
$image = [System.Drawing.Bitmap]::new(($rect.right - $rect.left), ($rect.bottom - $rect.top))
$graphics = [System.Drawing.Graphics]::FromImage($image)
try {
    $dc = $graphics.GetHdc()
    try {
        if (![WindowProbe]::PrintWindow($handle, $dc, 2)) { throw 'PrintWindow failed' }
    } finally { $graphics.ReleaseHdc($dc) }
    $image.Save($OutputFile, [System.Drawing.Imaging.ImageFormat]::Png)
} finally {
    $graphics.Dispose()
    $image.Dispose()
}
Write-Output "Native insets top=$top left=$left expectedCaption=$ExpectCaption"
# Resizable windows can have an invisible resize margin on all four sides.
if (($top - $left -ge 15) -ne [bool]$ExpectCaption) { throw 'Unexpected native title bar' }
