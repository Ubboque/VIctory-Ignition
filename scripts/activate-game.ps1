$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class GameWindow {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint from, uint to, bool attach);
}
"@
$game = Get-Process victory -ErrorAction Stop | Select-Object -First 1
$handle = $game.MainWindowHandle
$foreground = [GameWindow]::GetForegroundWindow()
$foregroundPid = 0
$foregroundThread = [GameWindow]::GetWindowThreadProcessId($foreground, [ref]$foregroundPid)
$gamePid = 0
$gameThread = [GameWindow]::GetWindowThreadProcessId($handle, [ref]$gamePid)
[GameWindow]::ShowWindow($handle, 9) | Out-Null
[GameWindow]::BringWindowToTop($handle) | Out-Null
[GameWindow]::AttachThreadInput($foregroundThread, $gameThread, $true) | Out-Null
try {
    [GameWindow]::SetForegroundWindow($handle) | Out-Null
} finally {
    [GameWindow]::AttachThreadInput($foregroundThread, $gameThread, $false) | Out-Null
}
Start-Sleep -Milliseconds 800
$foreground = [GameWindow]::GetForegroundWindow()
$text = New-Object System.Text.StringBuilder 512
[GameWindow]::GetWindowText($foreground, $text, $text.Capacity) | Out-Null
$foregroundPid = 0
[GameWindow]::GetWindowThreadProcessId($foreground, [ref]$foregroundPid) | Out-Null
Write-Output "game handle=$handle foreground=$foreground foregroundPid=$foregroundPid title=$text"
if ($foregroundPid -ne $game.Id) {
    throw "the game did not take the foreground"
}
Write-Output "game is foreground; use press-game-button.ps1 to send a held button"
