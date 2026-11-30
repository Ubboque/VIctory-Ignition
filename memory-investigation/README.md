# Memory investigation plan

This directory follows the `VERTEX MEMORY INVESTIGATION STANDARD` in `../AGENTS.md`.
It is a plan and evidence index, not a claim of results. Create a file here only
when the measurement behind it exists; do not add empty placeholder reports.

## Ground rules

- Preserve the baseline before any memory-affecting code, build, allocator,
  cache, or settings change.
- Record commit, branch, working-tree state, build profile, exe hash, runtime
  settings, machine, OS, CPU, RAM, pagefile, GPU, driver, and workload for every
  test. Use UTC in raw logs.
- Never treat reserved VA, committed bytes, private bytes, working set, touched
  bytes, GPU dedicated memory, GPU shared memory, or D3D12 heap capacity as
  interchangeable.
- Never add unused committed capacity, duplicate backing, or mapped-file pages
  to the same savings number. Report them separately.
- Classify every number: measured, derived from measured data, estimated from
  source, inferred but unverified, or unavailable.
- No deploy and no rollback replacement are part of this campaign.

## Existing instrumentation to use

- `scripts/memory-audit.ps1` — parses the existing AUDIT logs: committed ledger,
  committed-vs-touched, unused capacity, redundant backing, safe reclaim, OS
  paging, pool allocated/occupied/free, demand-risk counters, and pacing.
- `scripts/start-memory-ab-detached.ps1` — detached old-vs-new A/B runner.
- `scripts/lowspec-audit.ps1` — writes `hardware.json` and 1 Hz `memory.csv`
  with CPU, GPU, storage, pagefile, power scheme, NVIDIA data, available and
  committed bytes, commit limit, page reads, and process private bytes.
- In-process ledger and demand-risk counters already in `victory-gpu`;
  `memtel::ALIVE` / `by_site()` are diagnostic attribution only and are not
  additive with `pool::audit_blocks()`.

## Scenario matrix

Status is `pending` until the named run has raw evidence and a machine report.

| ID | Scenario | Purpose | Status |
|---|---|---|---|
| A | Clean startup | startup spikes and retained init memory | pending |
| B | Idle menu, 5 min | background churn and idle growth | pending |
| C | Loading/transition, repeated 5x | temporary buffers and stale resources | pending |
| D | Normal runtime, 15 min | baseline growth and pacing | pending |
| E | Extended runtime, 30–60 min | slow leaks and cache growth | pending |
| F | Repeated supported operations | cumulative growth, resize/recreate leaks | pending |
| G | Shutdown | cleanup warnings and release behavior | pending |
| H | Settings comparison | resolution/quality/cap/config memory effect | pending |
| I | Bounded stress only | resource creation/destruction and pressure | pending |

Dense-city A/B remains the first required workload. A run is valid only when
both exes are warm and the fresh log contains gameplay rather than preload-only
output.

## Evidence layout

Create these only as evidence is produced:

```text
memory-investigation/
├── README.md
├── system-inventory.json
├── system-inventory.md
├── environment.json
├── baseline/
├── logs/
├── snapshots/
├── profiles/
├── traces/
├── analysis/
│   ├── largest-allocations.csv
│   ├── largest-allocations.md
│   ├── subsystem-memory-breakdown.csv
│   ├── memory-growth.csv
│   ├── allocation-churn.csv
│   ├── gpu-resource-breakdown.csv
│   ├── leak-candidates.md
│   ├── fragmentation-analysis.md
│   ├── performance-correlation.md
│   └── findings.md
└── final-report.md
```

Large ETL/PIX/VMMap captures stay outside the source tree and are referenced by
path, hash, and collection settings.

## Required final answers

The final report must answer all 29 questions in the supplied campaign,
including the largest individual CPU and GPU allocations, ten largest
allocations, largest live allocation, subsystem attribution, peak private bytes,
peak working set, peak dedicated/shared GPU memory, cumulative allocation
volume, churn, long lifetimes, caches, duplication, post-load retention, growth
after repeated operations, genuine-leak evidence, fragmentation, reservations
that are not resident, sync patterns that prolong lifetimes, and what remains
unknown.

Use `NOT MEASURED`, `NOT AVAILABLE`, or `NOT VERIFIED` where appropriate, with
the reason. Do not claim a potential saving as an achieved saving; a second
controlled test must verify every optimization.
