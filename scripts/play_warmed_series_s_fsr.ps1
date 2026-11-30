param(
    [switch]$Check,
    [switch]$NoFsr,
    [string]$SettingsFile,
    [string]$Executable,
    [string]$ExpectedSha256,
    [string]$FidelityFxDir
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$install = Split-Path -Parent $repo
$overrides = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'warmed_series_s_profile.json') -Raw | ConvertFrom-Json
$gameDir = Join-Path $install 'xbox-ver'
$game = Join-Path $gameDir 'game_scarlett_master.exe'
$cache = Join-Path $install 'victory-play-cache'
$data = Join-Path $install 'victory-play-data'
if (!$Executable) {
    $Executable = Join-Path $repo 'target\sol-world-entry-baseline\victory.exe'
    $ExpectedSha256 = 'F52B70BCA4A1A4D007D97FC72A770A998714B9F30943370314C4014D5A4EE8E7'
}
if ($ExpectedSha256 -notmatch '^[a-f0-9]{64}$') { throw 'Supply -ExpectedSha256 for the selected build.' }
$Executable = (Resolve-Path -LiteralPath $Executable).ProviderPath
if ((Get-FileHash -LiteralPath $Executable -Algorithm SHA256).Hash -ne $ExpectedSha256) {
    throw 'The Victory executable does not match its expected SHA-256.'
}
if (!(Test-Path -LiteralPath $game -PathType Leaf)) { throw "Missing title executable $game" }
foreach ($dir in $cache, $data) {
    if (!(Test-Path -LiteralPath $dir -PathType Container)) { throw "Missing directory $dir" }
}

if (!$SettingsFile) {
    $settingsName = if ($NoFsr) { 'warmed-series-s-native-settings.txt' } else { 'warmed-series-s-settings.txt' }
    $SettingsFile = Join-Path $data $settingsName
}
$SettingsFile = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($SettingsFile)
if (!(Test-Path -LiteralPath (Split-Path -Parent $SettingsFile) -PathType Container)) {
    throw "The settings file needs an existing parent directory: $SettingsFile"
}

$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = $Executable
$start.WorkingDirectory = $repo
$start.Arguments = 'run "{0}" --console series-s --execute' -f $game
$start.UseShellExecute = $false
foreach ($key in @($start.EnvironmentVariables.Keys)) {
    if ($key -match '^(VICTORY_|RUST_LOG$)') { $start.EnvironmentVariables.Remove($key) }
}
foreach ($setting in $overrides.PSObject.Properties) {
    $start.EnvironmentVariables[$setting.Name] = [string]$setting.Value
}
$start.EnvironmentVariables['VICTORY_GAME_DIR'] = $gameDir
$start.EnvironmentVariables['VICTORY_CACHE_DIR'] = $cache
$start.EnvironmentVariables['VICTORY_DATA_DIR'] = $data

# Only the F1 rows that this Series S / FSR profile can apply may override the manifest.
$menuOverrides = @(
    'VICTORY_VSYNC', 'VICTORY_FSR_ASYNC', 'VICTORY_FPS_LINE', 'VICTORY_PANEL',
    'VICTORY_FULLSCREEN', 'VICTORY_MOUSE_CAPTURE', 'VICTORY_IME_ENGLISH',
    'VICTORY_AMBIENT', 'VICTORY_AMBIENT_SPECULAR', 'VICTORY_AMBIENT_AIR',
    'VICTORY_BVH_BUILDER', 'VICTORY_WATER_LIGHT', 'VICTORY_LEAVE_OUT',
    'VICTORY_EARLY_DEPTH', 'VICTORY_WC_NO_BACK', 'VICTORY_SOFT_VIEWS',
    'VICTORY_TEXTURE_NO_WAIT', 'VICTORY_RELAY', 'VICTORY_CARD_STEPS',
    'VICTORY_INDIRECT_BATCH', 'VICTORY_CARD_BUFFERS_MIN_KB', 'VICTORY_PORT_CONSTANTS'
)
$saved = @{}
if (Test-Path -LiteralPath $SettingsFile -PathType Leaf) {
    foreach ($line in Get-Content -LiteralPath $SettingsFile -Encoding UTF8) {
        if ($line -match '^\s*(VICTORY_[A-Z0-9_]+)\s*=(.*)$') {
            $saved[$Matches[1]] = $Matches[2].Trim()
        }
    }
}
$envVars = $start.EnvironmentVariables
# Whiplash floor-shimmer fix: cap glossy reflections at half the ambient light.
$envVars['VICTORY_AMBIENT_REFLECT'] = '0.5'
foreach ($key in $menuOverrides) {
    if (!$saved.ContainsKey($key)) { continue }
    if ($saved[$key] -eq '') { $envVars.Remove($key) }
    else { $envVars[$key] = $saved[$key] }
}
$framegen = if ($NoFsr -or $saved['VICTORY_MENU_FRAMEGEN'] -eq '0') { '0' } else { '2' }
$fps = $saved['VICTORY_MENU_FPS']
if ($fps -notin '30', '40', '60', '120', '1000') { $fps = '30' }
$envVars.Remove('VICTORY_FRAMEGEN')
$envVars.Remove('VICTORY_FSR_FRAMEGEN')
$envVars.Remove('VICTORY_STREAMLINE_PRESENT')
if ($framegen -eq '2') {
    if (!$FidelityFxDir) { $FidelityFxDir = Join-Path $repo 'amd-sdk\FidelityFX\bin' }
    $FidelityFxDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($FidelityFxDir)
    foreach ($dll in 'amd_fidelityfx_loader_dx12.dll', 'amd_fidelityfx_framegeneration_dx12.dll') {
        if (!(Test-Path -LiteralPath (Join-Path $FidelityFxDir $dll) -PathType Leaf)) {
            throw "Missing FidelityFX file $dll in $FidelityFxDir. Run scripts\get-amd-fsr.ps1 to install it."
        }
    }
    $envVars['VICTORY_FIDELITYFX_DIR'] = $FidelityFxDir
    $envVars['VICTORY_FSR_FRAMEGEN'] = '1'
    # Use the title's 720p-to-1080p upscale dispatch to supply FSR 3's frame inputs.
    $envVars['VICTORY_DLSS_MODE'] = 'quality'
}
$envVars['VICTORY_FRAMEGEN_X'] = $framegen
$envVars['VICTORY_FRAME_INTERVAL_US'] = [string][math]::Round(1000000 / [int]$fps)
$envVars['VICTORY_MENU_FRAMEGEN'] = $framegen
$envVars['VICTORY_MENU_FG_TYPE'] = 'fsr'
$envVars['VICTORY_MENU_FPS'] = $fps
$envVars['VICTORY_MENU_CONSOLE'] = 'series-s'
$envVars['VICTORY_MENU_DLSS'] = 'off'
$envVars['VICTORY_MENU_FILE'] = $SettingsFile
$envVars['VICTORY_MENU_PLAY'] = $PSCommandPath
$envVars['VICTORY_MENU_ARGS'] = "-SettingsFile '" + $SettingsFile.Replace("'", "''") + "'"
$envVars['VICTORY_MENU_ARGS'] += " -Executable '" + $Executable.Replace("'", "''") + "' -ExpectedSha256 $ExpectedSha256"
if ($FidelityFxDir) { $envVars['VICTORY_MENU_ARGS'] += " -FidelityFxDir '" + $FidelityFxDir.Replace("'", "''") + "'" }
if ($NoFsr) { $envVars['VICTORY_MENU_ARGS'] += ' -NoFsr' }
$logDir = Join-Path $env:LOCALAPPDATA 'victory\logs'
$logName = 'warmed-series-s-fg{0}-{1}-{2}.log' -f $framegen, (Get-Date -Format 'yyyyMMdd-HHmmss-fff'), $PID
$envVars['VICTORY_LOG_FILE'] = Join-Path $logDir $logName

if ($Check) {
    [pscustomobject]@{
        Executable = $start.FileName
        Arguments = $start.Arguments
        Overrides = @($envVars.Keys | Where-Object { $_ -match '^(VICTORY_|RUST_LOG$)' } |
            Sort-Object | ForEach-Object { '{0}={1}' -f $_, $envVars[$_] })
        AutomaticCutoffs = $false
    } | ConvertTo-Json -Depth 3
    return
}

if (Get-Process -Name victory,game_scarlett_master -ErrorAction SilentlyContinue) {
    throw 'Close the active Victory run first.'
}
New-Item -ItemType Directory -Path $logDir -Force | Out-Null
if ($env:VICTORY_PRELOAD -eq '1') {
    $runArguments = $start.Arguments
    $start.Arguments = 'preload "{0}"' -f $gameDir
    $preload = [System.Diagnostics.Process]::Start($start)
    try {
        $preload.WaitForExit()
        if ($preload.ExitCode -ne 0) { Write-Warning 'Shader preload exited early. Starting with the existing cache.' }
    } finally {
        $preload.Dispose()
        $start.Arguments = $runArguments
    }
}
Write-Host "Victory log $($envVars['VICTORY_LOG_FILE'])"
$process = [System.Diagnostics.Process]::Start($start)
try {
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) {
        Write-Warning ('Victory exited with code 0x{0:X8}. See {1}' -f $process.ExitCode, $envVars['VICTORY_LOG_FILE'])
    }
    exit $process.ExitCode
} finally {
    $process.Dispose()
}
