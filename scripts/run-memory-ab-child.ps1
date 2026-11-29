# Runs the A/B runner outside the short-lived harness shell. The harness stops
# background commands after a few minutes; Task Scheduler does not. This child
# writes a done marker so the caller can wait without polling a process.
param(
    [Parameter(Mandatory)][string]$OldExe,
    [Parameter(Mandatory)][string]$NewExe,
    [Parameter(Mandatory)][string]$GameExe,
    [ValidateRange(1, 240)][int]$Minutes = 35,
    [Parameter(Mandatory)][string]$OutDir,
    [switch]$SkipWarm
)

$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$main = Join-Path $PSScriptRoot 'run-memory-ab.ps1'
$out = Join-Path $OutDir 'runner-stdout.txt'
$err = Join-Path $OutDir 'runner-stderr.txt'
$done = Join-Path $OutDir 'runner-done.json'
$code = 1
try {
    & $main -OldExe $OldExe -NewExe $NewExe -GameExe $GameExe `
        -Minutes $Minutes -OutDir $OutDir -SkipWarm:$SkipWarm > $out 2> $err
    $code = if ($null -ne $LASTEXITCODE) { $LASTEXITCODE } else { 0 }
} catch {
    Add-Content -LiteralPath $err -Value ($_ | Out-String -Width 200)
}
[pscustomobject]@{
    Finished = (Get-Date).ToString('o')
    ExitCode = $code
    OutDir = $OutDir
} | ConvertTo-Json | Set-Content -LiteralPath $done
exit $code
