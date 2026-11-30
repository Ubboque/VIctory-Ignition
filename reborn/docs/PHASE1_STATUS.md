# Phase 1 status — physical backing milestones

Phase 1 starts at preserved checkpoint `cec489b` on `rebuild-from-scratch`.
No push, deploy, exe replacement, readiness-marker edit, or game launch is part
of any Phase 1 checkpoint.

## Checkpoint 1 — pooled physical backing

### Implemented

- `PooledBacking` replaces exact-size-only reuse with size-class heaps:
  - bounded size classes from 64 bytes to 16 MiB, chunk-aligned classes above
    that;
  - fresh blocks come from a heap bump cursor;
  - released blocks stay on a per-class free list and bump generation on reuse;
  - commit and decommit operate at heap-chunk granularity, so several live
    reservations share one committed chunk;
  - a chunk is decommitted only when its last committed block is released;
  - `reclaim_empty_heaps()` is the explicit empty-heap stage after reuse;
  - optional reservation budget rejects fresh claims but still permits reuse.
- `BackingStats` and `MemoryLedger` now keep `heap_capacity`,
  `committed_occupied`, and `committed_slack` separate. Unused heap capacity is
  never added to owned or duplicate bytes.
- `UnifiedRegistry::reclaim_empty_heaps()` uses only the backing lock and does
  not hold a registry shard or wait on a fence.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 40 passed, 0 failed
  (`core` 10, `gpu` 4, `memory` 20, `runtime` 6, app 0).
- `cargo test -p victory-reborn-memory concurrent --quiet` — 5 repeated runs,
  2 concurrent tests each, 0 failures.

### Measurement status

All numbers above are measured build/test results. No committed-RAM, GPU, FPS,
or workload improvement is claimed. The pooled allocator has not yet been wired
to a real D3D12 heap or an instrumented synthetic workload.

## Checkpoint 2 — authority, dirty upload, CPU mirror, queue-scoped reclamation

### Implemented

- `take_dirty_for_upload()` leaves authority at `Cpu`; `complete_upload()` is the
  only transition to `Coherent`, and rejects any remaining dirty range.
- `submit_gpu_write()` rejects pending CPU dirty data. It records the GPU
  authority on aliased owners without creating a second backing.
- `cpu_read()` materialises a separate CPU mirror only for a real CPU read of
  GPU-authoritative owner contents. The mirror uses the same bounded backing
  provider and appears only in the `duplicate` column.
- `release_cpu_mirror()` and `reclaim()` return mirror and primary bytes through
  the same release path and invalidate the retired handle generation.
- `complete_fence()` is queue-scoped and is called only after an external fence
  wait. No registry or backing method waits on a GPU fence.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 43 passed, 0 failed
  (`core` 10, `gpu` 4, `memory` 23, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 3 concurrent
  tests per run, 0 failures.
- Added tests cover dirty rejection before upload, real-read-only mirror
  creation, mirror release, alias authority propagation, stale view rejection,
  queue-local fence completion, and concurrent fence/reclaim racing.

### Measurement status

These are measured source-level results only. No committed-RAM reduction, GPU
memory reduction, FPS change, or workload improvement is claimed. No game was
launched and no deployed executable was changed.
