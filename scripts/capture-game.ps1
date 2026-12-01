$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class GameCapture {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
$game = Get-Process victory -ErrorAction Stop | Select-Object -First 1
$handle = $game.MainWindowHandle
$rect = New-Object GameCapture+RECT
[GameCapture]::GetWindowRect($handle, [ref]$rect) | Out-Null
$width = $rect.Right - $rect.Left
$height = $rect.Bottom - $rect.Top
$bitmap = New-Object System.Drawing.Bitmap $width, $height
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$dc = $graphics.GetHdc()
try {
    if (-not [GameCapture]::PrintWindow($handle, $dc, 2)) {
        throw "PrintWindow failed"
    }
} finally {
    $graphics.ReleaseHdc($dc)
    $graphics.Dispose()
}
$full = Join-Path $env:TEMP 'victory-game-window.png'
$bitmap.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
$small = Join-Path $env:TEMP 'victory-game-window-small.jpg'
$scaled = New-Object System.Drawing.Bitmap 1280, ([int]($height * 1280 / $width))
$scaledGraphics = [System.Drawing.Graphics]::FromImage($scaled)
try {
    $scaledGraphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $scaledGraphics.DrawImage($bitmap, 0, 0, $scaled.Width, $scaled.Height)
    $scaled.Save($small, [System.Drawing.Imaging.ImageFormat]::Jpeg)
} finally {
    $scaledGraphics.Dispose()
    $scaled.Dispose()
    $bitmap.Dispose()
}
Write-Output $small
