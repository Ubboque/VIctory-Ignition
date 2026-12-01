[CmdletBinding()]
param(
    [string]$GameExe,
    [ValidateSet("Capture", "Census", "Run")]
    [string]$Mode = "Capture",
    [string]$OutputDirectory
)

$ErrorActionPreference = "Stop"

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$victory = Join-Path $repo "target\release\victory.exe"
if (-not (Test-Path -LiteralPath $victory -PathType Leaf)) {
    throw "Build the release launcher first: cargo build --locked --release -p victory"
}

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $env:LOCALAPPDATA "victory\hybrid-baseline"
}
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$log = Join-Path $OutputDirectory "legacy-baseline-$stamp.txt"
$lines = [System.Collections.Generic.List[string]]::new()
$exitCode = 0

function Add-Line([string]$text) {
    $lines.Add($text)
    Write-Host $text
}

function Add-Command([string]$label, [scriptblock]$command) {
    Add-Line ""
    Add-Line "## $label"
    try {
        $output = & $command 2>&1 | Out-String
        if (-not [string]::IsNullOrWhiteSpace($output)) {
            $lines.Add($output.TrimEnd())
            Write-Host $output.TrimEnd()
        }
        if ($LASTEXITCODE -ne 0) {
            Add-Line "exit_code=$LASTEXITCODE"
            $script:exitCode = $LASTEXITCODE
        }
    }
    catch {
        Add-Line "error=$($_.Exception.Message)"
        $script:exitCode = 1
        throw
    }
}

$game = $null
if (-not [string]::IsNullOrWhiteSpace($GameExe)) {
    $game = (Resolve-Path -LiteralPath $GameExe).Path
    if (-not $game.EndsWith(".exe", [StringComparison]::OrdinalIgnoreCase)) {
        throw "GameExe must name a .exe: $game"
    }
    $repoPrefix = $repo.TrimEnd('\') + '\'
    if ($game.StartsWith($repoPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "GameExe must be outside the repository; the asset policy forbids game files in the source tree."
    }
}

try {
    Add-Line "cp43_legacy_baseline=start"
    Add-Line "timestamp_utc=$([DateTime]::UtcNow.ToString('o'))"
    Add-Line "repo=$repo"
    Add-Line "mode=$Mode"
    Add-Line "launcher=$victory"
    Add-Line "launcher_sha256=$((Get-FileHash -Algorithm SHA256 -LiteralPath $victory).Hash.ToLowerInvariant())"
    Add-Line "branch=$(git -C $repo rev-parse --abbrev-ref HEAD)"
    Add-Line "commit=$(git -C $repo rev-parse HEAD)"
    Add-Line "worktree_dirty=$((git -C $repo status --porcelain).Length -gt 0)"
    Add-Line "rustc=$((rustc --version) -join ' ')"
    Add-Line "cargo=$((cargo --version) -join ' ')"
    Add-Line "os=$((Get-CimInstance Win32_OperatingSystem).Caption)"
    Add-Line "ram_bytes=$((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory)"
    Add-Line "cpu=$((Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name))"
    Add-Line "logical_processors=$((Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty NumberOfLogicalProcessors))"
    Add-Line "gpu_and_driver=$((Get-CimInstance Win32_VideoController | ForEach-Object { "$($_.Name)/$($_.DriverVersion)" }) -join '; ')"

    Add-Command "launcher config" { & $victory config }
    Add-Command "launcher help" { & $victory --help }

    if ($null -ne $game) {
        Add-Line ""
        Add-Line "game_exe=$game"
        Add-Line "game_sha256=$((Get-FileHash -Algorithm SHA256 -LiteralPath $game).Hash.ToLowerInvariant())"
        Add-Line "game_size=$((Get-Item -LiteralPath $game).Length)"
        $gameDir = Split-Path -Parent $game
        Add-Line "game_dir=$gameDir"
        Add-Line "legacy_logs=$env:LOCALAPPDATA\victory\logs"

        if ($Mode -eq "Census") {
            Add-Command "legacy import census (read-only)" {
                & $victory census $gameDir --missing
            }
        }
        elseif ($Mode -eq "Run") {
            Add-Line "warning=this mode executes the authorised title and may open a game window"
            Add-Command "legacy title run" {
                & $victory run $game --execute
            }
        }
    }
    elseif ($Mode -ne "Capture") {
        throw "-Mode $Mode requires -GameExe."
    }

    Add-Line ""
    Add-Line "cp43_legacy_baseline=complete"
}
finally {
    $lines | Set-Content -LiteralPath $log -Encoding utf8
    Write-Host ""
    Write-Host "baseline_log=$log"
}

exit $exitCode
