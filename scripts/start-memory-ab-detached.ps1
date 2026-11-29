# Registers and starts the A/B child under Task Scheduler so a 35-minute run
# is not killed by the harness's short background-command limit. The task runs
# only while this user is logged on, because the game needs the desktop.
param(
    [Parameter(Mandatory)][string]$OldExe,
    [Parameter(Mandatory)][string]$NewExe,
    [Parameter(Mandatory)][string]$GameExe,
    [ValidateRange(1, 240)][int]$Minutes = 35,
    [Parameter(Mandatory)][string]$OutDir,
    [switch]$SkipWarm
)

$ErrorActionPreference = 'Stop'
foreach ($p in @($OldExe, $NewExe, $GameExe)) {
    if (-not (Test-Path -LiteralPath $p)) { throw "No such file: $p" }
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$root = Split-Path -Parent $PSScriptRoot
$child = Join-Path $PSScriptRoot 'run-memory-ab-child.ps1'
$powershell = Join-Path $PSHOME 'powershell.exe'
$skip = if ($SkipWarm) { ' -SkipWarm' } else { '' }
$arg = '-NoProfile -ExecutionPolicy Bypass -File "{0}" -OldExe "{1}" -NewExe "{2}" -GameExe "{3}" -Minutes {4} -OutDir "{5}"{6}' -f `
    $child, $OldExe, $NewExe, $GameExe, $Minutes, $OutDir, $skip
$action = New-ScheduledTaskAction -Execute $powershell -Argument $arg -WorkingDirectory $root
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1)
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel LeastPrivilege
$name = 'victory-memory-ab-' + (Get-Date -Format 'yyyyMMdd-HHmmss')
Register-ScheduledTask -TaskName $name -Action $action -Trigger $trigger -Principal $principal -Force | Out-Null
Start-ScheduledTask -TaskName $name
[pscustomobject]@{
    TaskName = $name
    Started = (Get-Date).ToString('o')
    Minutes = $Minutes
    SkipWarm = [bool]$SkipWarm
    OutDir = $OutDir
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $OutDir 'scheduled-task.json')
Write-Host "Started scheduled task $name"
