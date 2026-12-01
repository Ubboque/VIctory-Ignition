param(
    [ValidateSet('Enter', 'Backspace', 'Y', 'X', 'Escape')]
    [string]$Key = 'Enter',
    [int]$HoldMs = 180
)
$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class GameKeys {
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
"@
# Never send a global key to whatever happens to be in front (a failed
# activation used to put Enter into Freebuff itself).
$game = Get-Process victory -ErrorAction Stop | Select-Object -First 1
$foregroundPid = 0
[GameKeys]::GetWindowThreadProcessId([GameKeys]::GetForegroundWindow(), [ref]$foregroundPid) | Out-Null
if ($foregroundPid -ne $game.Id) {
    throw "refusing to send ${Key}: the foreground PID is $foregroundPid, not victory $($game.Id)"
}
# FALLBACK_BUTTONS in gameinput.rs: Enter=A, Backspace=B, Y=Y, X=X, Esc=Menu.
$vk, $scan = switch ($Key) {
    'Enter'     { 0x0D, 0x1C }
    'Backspace' { 0x08, 0x0E }
    'Y'         { 0x59, 0x15 }
    'X'         { 0x58, 0x2D }
    'Escape'    { 0x1B, 0x01 }
}
[GameKeys]::keybd_event([byte]$vk, [byte]$scan, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds $HoldMs
[GameKeys]::keybd_event([byte]$vk, [byte]$scan, 2, [UIntPtr]::Zero)
Write-Output "held $Key for $HoldMs ms"
