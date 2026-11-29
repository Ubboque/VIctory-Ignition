# Summarises the committed-vs-used audit lines from a diagnostics log.
#
#   .\scripts\memory-audit.ps1 -Log "$env:LOCALAPPDATA\victory\logs\victory-nvidia-....log"
#
# Nothing here changes the game or the layer. It only parses lines already
# written by `memory_audit::log_due()` and the existing memory telemetry.
param([Parameter(Mandatory)][string]$Log)

if (-not (Test-Path -LiteralPath $Log)) { throw "No log: $Log" }

function Parse-Pairs([string]$text) {
    $pairs = @{}
    foreach ($m in [regex]::Matches($text, '([a-zA-Z_][a-zA-Z0-9_]*)=(-?\d+(?:\.\d+)?|n/a)')) {
        $pairs[$m.Groups[1].Value] = $m.Groups[2].Value
    }
    return $pairs
}

function Num([object]$pairs, [string]$key) {
    if ($null -ne $pairs -and $pairs.ContainsKey($key) -and $pairs[$key] -ne 'n/a') {
        return [double]$pairs[$key]
    }
    return $null
}

$lines = Get-Content -LiteralPath $Log
$rows = @()
$ledger = @()
$demand = @()
$pace = @()
$freezes = @()
$priority = @()
$budget = @()
$index = 0
foreach ($raw in $lines) {
    $index++
    $pairs = Parse-Pairs $raw
    # Only the uniform eight-slot owner lines have `: res=`; the explanatory
    # header, ledger, lifetime and risk lines must not become fake owners.
    if ($raw -match 'memory audit ([^:]+): res=') {
        $owner = $Matches[1].Trim()
        # `texture` is both a pool name and a direct-owner name. The pool note
        # says `pool occupied=`; direct owner notes say `idle_raw=`.
        if ($raw -match 'pool occupied=') { $kind = 'pool' }
        elseif ($raw -match 'idle_raw=') { $kind = 'owner' }
        elseif ($owner -eq 'os process') { $kind = 'os' }
        elseif ($owner -like 'va map*') { $kind = 'va' }
        elseif ($owner -like 'shadow duplicate*') { $kind = 'shadow' }
        else { $kind = 'owner' }
        $poolOccupied = if ($raw -match 'pool occupied=(\d+) MB') { [double]$Matches[1] } else { $null }
        $rows += [pscustomobject]@{
            Line = $index
            Kind = $kind
            Owner = $owner
            ResMB = Num $pairs 'res'
            ComMB = Num $pairs 'com'
            ResidentMB = Num $pairs 'now'
            TouchedMB = Num $pairs 'tch'
            IdleMs = Num $pairs 'idle_ms'
            DuplicateMB = Num $pairs 'dup'
            FreeMB = Num $pairs 'free'
            ReclaimMB = Num $pairs 'reclaim'
            PoolOccupiedMB = $poolOccupied
        }
    }
    if ($raw -match 'memory audit committed ledger') { $ledger += $raw }
    if ($raw -match 'memory audit demand-driven risk') { $demand += $raw }
    if ($raw -match 'residency priorities set|residency priority unavailable') { $priority += $raw }
    if ($raw -match 'DXGI budget changes|budget-change event') { $budget += $raw }
    $num = '[0-9]+(?:\.[0-9]+)?'
    if ($raw -match "victory_gpu::host:.*?\[p50 ($num), p95 ($num), p99 ($num), p99\.9 ($num), max ($num) ms\]") {
        $pace += [pscustomobject]@{
            Line = $index
            P50 = [double]$Matches[1]
            P95 = [double]$Matches[2]
            P99 = [double]$Matches[3]
            P999 = [double]$Matches[4]
            Max = [double]$Matches[5]
        }
    }
    if ($raw -match "major freeze attributed .*? ms=($num)") { $freezes += [double]$Matches[1] }
}

$os = @($rows | Where-Object { $_.Kind -eq 'os' })
$va = @($rows | Where-Object { $_.Kind -eq 'va' })
$shadow = @($rows | Where-Object { $_.Kind -eq 'shadow' })
$pools = @($rows | Where-Object { $_.Kind -eq 'pool' })
$subs = @($rows | Where-Object { $_.Kind -eq 'owner' })

function Stats([object[]]$values, [string]$name) {
    $v = @($values | Where-Object { $null -ne $_ })
    if ($v.Count -eq 0) { return [pscustomobject]@{ Metric = $name; Min = $null; Last = $null; Max = $null; Samples = 0 } }
    return [pscustomobject]@{
        Metric = $name
        Min = ($v | Measure-Object -Minimum).Minimum
        Last = $v[-1]
        Max = ($v | Measure-Object -Maximum).Maximum
        Samples = $v.Count
    }
}

Write-Host "Audit samples: $($rows.Count) owner lines, $($os.Count) OS samples"
if ($os.Count -eq 0) {
    Write-Host 'No audit lines in this log. Build with --features diagnostics and run long enough for the 30 s line.'
} else {
    Write-Host ''
    Write-Host 'Process commitment and resident-at-now (MB):'
    @(
        Stats @($os.ComMB) 'os committed'
        Stats @($os.ResidentMB) 'os working set'
        Stats @($va.ComMB) 'va map private committed'
        Stats @($va.ResidentMB) 'va map sampled resident'
    ) | Format-Table -AutoSize

    Write-Host 'Pool backing (MB):'
    foreach ($name in @('texture', 'staging', 'shared', 'mapped')) {
        $r = @($pools | Where-Object { $_.Owner -eq $name })
        @(
            Stats @($r.ComMB) "$name committed"
            Stats @($r.PoolOccupiedMB) "$name occupied"
            Stats @($r.ResMB) "$name allocated"
            Stats @($r.FreeMB) "$name free"
            Stats @($r.TouchedMB) "$name touched"
            Stats @($r.ReclaimMB) "$name eligible"
        ) | Format-Table -AutoSize
    }

    Write-Host 'Redundant backing and idle-unheld candidates:'
    @(
        Stats @($shadow.DuplicateMB) 'shadow redundant backing'
        Stats @($shadow.ReclaimMB) 'shadow reclaimable (normally n/a)'
    ) | Format-Table -AutoSize

    Write-Host 'Direct committed allocations by subsystem (MB):'
    foreach ($name in @('resource', 'texture', 'detile', 'host')) {
        $r = @($subs | Where-Object { $_.Owner -eq $name })
        @(
            Stats @($r.ComMB) "$name direct committed"
            Stats @($r.TouchedMB) "$name touched"
            Stats @($r.ReclaimMB) "$name eligible"
        ) | Format-Table -AutoSize
    }

    Write-Host 'Last non-overlapping ledger lines:'
    $ledger | Select-Object -Last 6 | ForEach-Object { Write-Host $_ }

    Write-Host 'Last demand-driven risk lines:'
    $demand | Select-Object -Last 3 | ForEach-Object { Write-Host $_ }

    Write-Host 'Residency priority and DXGI budget hints:'
    $priority | Select-Object -Last 3 | ForEach-Object { Write-Host $_ }
    $budget | Select-Object -Last 3 | ForEach-Object { Write-Host $_ }
}

Write-Host ''
Write-Host 'Frame pacing gate (ms):'
if ($pace.Count -eq 0) {
    Write-Host 'No host frame-pacing lines in this log.'
} else {
    $tail = @($pace | Select-Object -Last 30)
    @(
        Stats @($pace.P99) 'p99 all'
        Stats @($pace.P999) 'p99.9 all'
        Stats @($pace.Max) 'max all'
        Stats @($tail.P50) 'p50 last30'
        Stats @($tail.P95) 'p95 last30'
        Stats @($tail.P99) 'p99 last30'
        Stats @($tail.P999) 'p99.9 last30'
        Stats @($tail.Max) 'max last30'
    ) | Format-Table -AutoSize
}
$multi = @($freezes | Where-Object { $_ -ge 1000 })
Write-Host "Major freeze lines: $($freezes.Count), >=1000 ms: $($multi.Count), worst $(if ($freezes.Count) { ($freezes | Measure-Object -Maximum).Maximum } else { 'n/a' }) ms"
