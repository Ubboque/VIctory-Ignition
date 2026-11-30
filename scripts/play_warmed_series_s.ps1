param(
    [switch]$Check,
    [string]$SettingsFile
)

$launchArgs = @{ NoFsr = $true; Check = $Check }
if ($SettingsFile) { $launchArgs.SettingsFile = $SettingsFile }
& (Join-Path $PSScriptRoot 'play_warmed_series_s_fsr.ps1') @launchArgs
if (!$Check) { exit $LASTEXITCODE }
