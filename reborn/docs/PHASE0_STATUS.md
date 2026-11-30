# Phase 0 status — validated local checkpoint

Branch: `rebuild-from-scratch`

Reference: `64f35bdec7c21f9a7b0dc7762299fdf242bc1333`

Reference tag: `baseline-before-through-idle-reclaim`

## Completed in this checkpoint

- New independent Rust workspace under `reborn/`, excluded from the reference
  workspace so the old build graph is unchanged.
- Shared ownership contract written before subsystem implementation.
- Core identities, state axes, bounded config, hardware profile, and explicit
  telemetry sink.
- Memory foundation: sharded registry, demand-driven backing, dirty-range
  merging, pressure hysteresis, non-overlapping ledger, concurrent first-access
  coalescing, queue-scoped fences, generation-invalidated reclamation, and
  coherent views with one authoritative backing.
- GPU contracts: sync step ordering, generation-checked descriptors, explicit
  residency reserves.
- Runtime: bounded worker budget, native-only frame statistics, and a gate
  evaluator that consumes measured values only.
- Read-only audits of the reference tree are consolidated below. No reference
  source, build flag, runtime setting, readiness marker, game asset, deployed
  exe, or pushed commit was changed by those audits.

## Validation performed on the rebuilt workspace

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 35 passed, 0 failed
  (`core` 10, `gpu` 4, `memory` 15, `runtime` 6, app 0).
- `cargo run -p victory-reborn -- --version` — `victory-reborn phase0`.
- `git diff --check` — clean at the checkpoint boundary.

These are source, build, and synthetic-test results. They are not hardware,
gameplay, allocation-stack, frame-pacing, or memory-reduction measurements.

## Consolidated Phase 0 audit findings

All audit observations below are read-only source/test-coverage findings from
the reference tree, not rerun gameplay measurements. Runtime truth is marked
unavailable unless an artifact is named.

### Tooling

Retain: toolchain pinning, `diag` profile, diagnostics feature separation, CI
clippy/test gates, xtask asset policy, `memory_audit.rs`, `memory-audit.ps1`,
`run-memory-ab.ps1`, `lowspec-audit.ps1`, shader emit tests, loader/HLE safety
tests, and GPU replay regression tests.

Gap: the reference tree had no machine-checkable Project 10GB gate or canonical
workload spec. `BENCHMARK_SPEC.md` and `victory_reborn_runtime::gate` are the
first rebuild-side answer to that gap; they still require wiring to real
instrumented runs.

### Memory, coherency, and ledger

Retain as design constraints: four independent state axes, non-overlapping
ledger attribution, pool block/piece/rest/fenced-return ownership, fenced
retire path, shadow-duplicate diagnostics kept separate from owned bytes,
texback generation invalidation, and demand-driven backing structure.

Replace in the rebuild, not in the reference: `committed - touched` as a
reclaimability test, stale direct-indexed copies, over-conservative
`card_room_kept()`, placed-texture filler duplicates, and old reserve
heuristics.

Non-additive counters: `memtel::ALIVE`/`by_site()` are diagnostic attribution
only and must never be added to `pool::audit_blocks()`. Duplicate bytes, unused
heap capacity, coherent-view bytes, and safely reclaimable bytes are separate
ledger columns.

### Command submission and presentation

Frame identity is intentionally split between title tokens, present frames, and
stall ordinals. Native FPS and displayed/FG FPS are separate. Submission is
serialized under `self.submitted`. FG has strict line, swap-chain, input-slot,
pairing, and reset constraints. No proven deadlock was found in the inspected
paths. Current Victory FPS and pacing values from the inspected MFG logs are
unavailable.

The rebuild must preserve the present fast path: present waits only its own
frame fence, never a full GPU drain. No diagnostic lock may be inserted between
FG markers and DXGI Present.

### GPU, residency, descriptors, and streaming

Source-verified bounded or admission-controlled areas include commit sampling,
texture/bake admission, dynamic descriptor allocation, reclaim workers, detile
rings, upload-ahead queues, PSO waits, indirect clamps, and zone deloading.
Several mitigations are default-off: GPU detiling, upload-ahead, indirect merge,
detile trim, staged indirect rest, and strict residency. Their production
benefit is therefore unavailable without a real workload.

The largest still-visible source-level visual risk is dynamic descriptor-slot
exhaustion: the reference path deliberately pushes an invalid slot and drops
the draw after fencing fails to free slots. This fails closed against invalid
reads but can omit content. The rebuild must retain fail-closed behavior and
report the event rather than silently substituting a stale slot.

Retention policies are intentional in several places: freed blocks, staging
buffers, host texture copies, mapped pipeline-library pages, and completed-flight
descriptor tables. They protect against faults and device loss, but their real
committed-memory impact is unavailable.

Host list audit capacity, texture audit bytes, `texture::LET_GO`, detile
capacity, and descriptor `views_kept()` contain high-water, since-start,
excluded, or estimated components. They must not be summed as live bytes.

No quantitative claim about committed RAM, FPS/P95/P99/P99.9, page faults,
black water, reflections, FG artifacts, or GiB reclaimed is made from these
audits. Those values remain unavailable until a standardized instrumented run
exists.

## Unresolved risks

- No D3D12 device integration exists yet; all backing in the current checkpoint
  is synthetic and used only for correctness tests.
- No real workload has been run against the rebuilt workspace.
- No committed-memory or frame-time improvement is claimed.
- OS-specific hardware detection is not implemented; `HardwareProfile` currently
  accepts explicit profiles or a conservative `available_parallelism` profile.
- E457 preload completion and the current pipeline-cache readiness state are
  unresolved. No game was launched or stopped after the user requested a stop.
- No AMD CPU or GPU validation results exist; no Ryzen/EPYC or AMD GPU claim is
  made.
- No deploy approval exists. No push, deployment, exe replacement, readiness
  marker edit, frame-cap/FG/present change, or rollback replacement is part of
  this checkpoint.
