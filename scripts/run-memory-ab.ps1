# Runs the old deployed exe and a candidate build through the same dense-city
# workload, with the same saved settings and no self-restart. Both exes are
# warmed in their own identity before the timed runs: the driver's host
# pipelines are keyed by program path, so an unwarmed candidate otherwise
# spends the whole window in `victory preload` and measures nothing.
#
#   .\scripts\run-memory-ab.ps1 `
#     -OldExe 'D:\GTA6\GTA6.Xbox.v1.0.2.1-CYBERLEEK\victory.exe' `
#     -NewExe 'D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main\target\diag\victory.exe' `
#     -GameExe 'D:\GTA6\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe' `
#     -Minutes 35
#
# The layer writes its own log to %LOCALAPPDATA%\victory\logs. New logs are
# copied to -OutDir with old_/new_ prefixes. Nothing is pushed or deployed.
param(
    [Parameter(Mandatory)][string]$OldExe,
    [Parameter(Mandatory)][string]$NewExe,
    [Parameter(Mandatory)][string]$GameExe,
    [ValidateRange(1, 240)][int]$Minutes = 35,
    [string]$OutDir = (Join-Path $env:TEMP 'victory-memory-ab'),
    [switch]$SkipWarm
)

$ErrorActionPreference = 'Stop'
foreach ($p in @($OldExe, $NewExe, $GameExe)) {
    if (-not (Test-Path -LiteralPath $p)) { throw "No such file: $p" }
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$logs = Join-Path $env:LOCALAPPDATA 'victory\logs'
$settings = Join-Path $env:LOCALAPPDATA 'victory\victory-settings.txt'
New-Item -ItemType Directory -Force -Path $logs | Out-Null
if (-not (Test-Path -LiteralPath $settings)) { throw "No such file: $settings" }
$settingsHash = (Get-FileHash -LiteralPath $settings -Algorithm SHA256).Hash
$gameHash = (Get-FileHash -LiteralPath $GameExe -Algorithm SHA256).Hash
$gameFolder = Split-Path -Parent $GameExe
if ([string]::IsNullOrWhiteSpace($gameFolder) -or -not (Test-Path -LiteralPath $gameFolder)) {
    throw "No game folder for: $GameExe"
}

# Leftover switches from a shell would break identical settings. Path settings
# stay; everything else comes from victory-settings.txt and the one --set.
$keep = @('VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR',
          'VICTORY_STREAMLINE_DIR', 'VICTORY_FIDELITYFX_DIR')
Get-ChildItem Env:VICTORY_* -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -notin $keep } |
    ForEach-Object { Remove-Item "Env:$($_.Name)" }

function Ensure-Warm([string]$label, [string]$exe, [string]$folder) {
    $out = Join-Path $OutDir "$label-warmup-stdout.txt"
    $err = Join-Path $OutDir "$label-warmup-stderr.txt"
    Write-Host "$label : warming caches for $exe over $folder"
    $p = Start-Process -FilePath $exe -ArgumentList @('preload', $folder) `
        -RedirectStandardOutput $out -RedirectStandardError $err -PassThru -Wait
    if ($p.ExitCode -ne 0) {
        throw "$label preload exited $($p.ExitCode); see $err"
    }
    [pscustomobject]@{
        Label = $label
        Exe = $exe
        Sha256 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        WarmupExit = $p.ExitCode
        Stdout = $out
        Stderr = $err
    }
}

function Run-One([string]$label, [string]$exe) {
    $before = @(Get-ChildItem -LiteralPath $logs -File -Filter '*.log' -ErrorAction SilentlyContinue |
                Select-Object -ExpandProperty FullName)
    $stdout = Join-Path $OutDir "$label-stdout.txt"
    $stderr = Join-Path $OutDir "$label-stderr.txt"
    Write-Host "$label : $exe"
    $p = Start-Process -FilePath $exe `
        -ArgumentList @('play', $GameExe, '--set', 'VICTORY_WARMUP_RESTART=0') `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
    $timedOut = $false
    try { Wait-Process -Id $p.Id -Timeout ($Minutes * 60) -ErrorAction Stop }
    catch { $timedOut = $true }
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
    $p.WaitForExit()
    $after = @(Get-ChildItem -LiteralPath $logs -File -Filter '*.log' -ErrorAction SilentlyContinue |
               Select-Object -ExpandProperty FullName)
    $fresh = @($after | Where-Object { $_ -notin $before })
    foreach ($f in $fresh) {
        Copy-Item -LiteralPath $f -Destination (Join-Path $OutDir "$label-$(Split-Path $f -Leaf)") -Force
    }
    if ($fresh.Count -eq 0) { throw "$label run produced no fresh log" }
    # A warm-up-only run has no gameplay pacing lines. Reject it here instead
    # of letting an invalid preload window look like a measurement. The old
    # deployed exe cannot emit the new 30 s memory audit line, so that line is
    # NOT required here; the parser reports it as absent when it is absent.
    $eligible = @($fresh | Where-Object {
        Select-String -LiteralPath $_ -Pattern 'frame pacing attribution' -Quiet
    })
    if ($eligible.Count -eq 0) {
        throw "$label log has no frame pacing lines; the run did not reach the game"
    }
    [pscustomobject]@{
        Label = $label
        Exe = $exe
        Sha256 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        SettingsSha256 = (Get-FileHash -LiteralPath $settings -Algorithm SHA256).Hash
        GameSha256 = $gameHash
        SetArg = 'VICTORY_WARMUP_RESTART=0'
        TimedOut = $timedOut
        ExitCode = if ($p.HasExited) { $p.ExitCode } else { $null }
        Logs = $fresh.Count
        Stdout = $stdout
        Stderr = $stderr
    }
}

$warm = @()
if ($SkipWarm) {
    Write-Host 'Skipping preload; both pipeline identities must already be warm.'
    $warm += [pscustomobject]@{ Label = 'old'; Exe = $OldExe; Sha256 = (Get-FileHash -LiteralPath $OldExe -Algorithm SHA256).Hash; Warmup = 'skipped' }
    $warm += [pscustomobject]@{ Label = 'new'; Exe = $NewExe; Sha256 = (Get-FileHash -LiteralPath $NewExe -Algorithm SHA256).Hash; Warmup = 'skipped' }
} else {
    $warm += Ensure-Warm 'old' $OldExe $gameFolder
    $warm += Ensure-Warm 'new' $NewExe $gameFolder
}
$warm | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $OutDir 'warmups.json')

$results = @()
$results += Run-One 'old' $OldExe
$results += Run-One 'new' $NewExe
if (@($results.SettingsSha256 | Select-Object -Unique).Count -ne 1) {
    throw 'victory-settings.txt changed during A/B; measurements are not comparable'
}
$results | Format-Table -AutoSize
$results | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $OutDir 'runs.json')
Write-Host "Logs and hashes: $OutDir"
