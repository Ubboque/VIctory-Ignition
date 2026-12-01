$ErrorActionPreference = 'Stop'
$game = Get-Process victory -ErrorAction Stop | Select-Object -First 1
$shell = New-Object -ComObject WScript.Shell
if (-not $shell.AppActivate($game.Id)) {
    throw "could not activate victory.exe (PID $($game.Id))"
}
Start-Sleep -Milliseconds 750
$shell.SendKeys('{ENTER}')
Write-Output "sent Enter to victory.exe PID $($game.Id)"
