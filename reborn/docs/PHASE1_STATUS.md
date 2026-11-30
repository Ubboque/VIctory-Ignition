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

## Checkpoint 3 — synthetic allocation/residency/reclamation benchmark

### Implemented

- `victory-reborn --bench-phase1` runs a deterministic synthetic workload:
  declare → demand commit → residency claims → alias views → dirty upload →
  CPU mirror → queue-scoped fences → cold pass → reclaim → block reuse →
  empty-heap reclaim.
- `ResidencyTracker` enforces explicit `ResidencyBudget` claims and rejects
  duplicate or over-budget residency without querying DXGI.
- `MemoryLedger` now reports `reusable_blocks`, `reused_blocks`, and
  `empty_heaps` as allocator diagnostics, separate from owned bytes.
- CPU mirror creation now goes through `materialise()` on a temporary internal
  resource and transfers the backing to the owner record. This preserves the
  contract rule that `materialise()` is the only registry entry point that
  commits backing. Concurrency is claimed with `mirror_claiming`, so repeated
  CPU reads cannot create two mirrors.
- `declare_with_id()` advances `next_resource`, preventing internal mirror
  allocation from colliding with explicitly declared IDs.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 45 passed, 0 failed
  (`core` 10, `gpu` 5, `memory` 24, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-phase1` — 3 repeated runs,
  identical allocator counters, 0 failures.

### Measured synthetic results

Raw log: `local-kbm/phase1-synthetic-bench.log`, SHA-256
`48F404E4A0D735EAA927592FFCB8768E3D772CA9BB9B73A7EA67666E9ED9B807`.
Repeat log: `local-kbm/phase1-synthetic-bench-repeat.log`.

For 240 declared resources requesting `45,830,592` bytes:

- declared committed bytes: `0` — measured.
- after materialisation: committed `75,497,472`, committed_occupied
  `45,830,592`, heap capacity `75,497,472`, slack `29,668,880` — measured.
  Slack is size-class overhead, not savings and not reclaimability evidence.
- 32 alias views: committed unchanged at `75,497,472`, duplicate `0` —
  measured.
- CPU mirror: duplicate `256` while committed delta `0` — measured. The
  duplicate is a separate copy; zero delta only means the pool's already
  committed size class covered it. This is not deduplication proof.
- residency claims: 240 resources, `45,830,592` tracked bytes using a
  synthetic `local_used` proxy — measured synthetic, not DXGI/VRAM.
- reclaim: 240 candidates, `45,830,592` requested bytes reclaimed, committed
  after reclaim `0`, 241 reusable blocks — measured.
- reuse: 239 blocks reused, committed returned to `75,497,472` — measured.
- empty-heap reclaim: `75,497,472` heap bytes returned, final heap capacity
  `0`, final committed `0` — measured.
- release-build CPU wall time: materialise `0.120–0.148 ms`, reclaim
  `0.160–0.256 ms`, reuse `0.178–0.395 ms` — measured synthetic, not a
  gameplay CPU-submission gate result.

`os_committed` was unavailable, so ledger `unattributed` is not claimed as
zero attribution from a real process measurement. No D3D12 device, DXGI query,
game workload, GPU memory, FPS, or stutter result is claimed.

## Checkpoint 4 — claim/wait/finalise reclamation sequence

### Implemented

- `claim_reclaim()` snapshots reclaimable candidates while shard locks are
  held, then releases those locks.
- `finalize_reclaim()` reacquires the registry shard, revalidates generation
  and reclaimability, and fails closed on stale claims.
- The benchmark now exercises `claim_reclaim()` → external phase →
  `finalize_reclaim()` for both the primary and reuse reclamation cycles.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 47 passed, 0 failed
  (`core` 10, `gpu` 5, `memory` 26, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-phase1` — 3 repeated runs
  after the sequence change, identical allocator counters, 0 failures.
- New tests prove a concurrent registry operation completes while an external
  wait phase is in progress, and that a stale claim fails closed instead of
  releasing reused backing.

### Measurement status

No new hardware or workload result is claimed. All values remain synthetic
source-level measurements as classified in checkpoint 3.

## Checkpoint 5 — proven content-equal sharing

### Implemented

- `BackingProvider::committed_bytes_equal()` compares committed bytes and fails
  closed (`false`) for providers that cannot expose bytes.
- `BackingProvider::write_committed()` writes resource-relative bytes. The
  pooled implementation now adds the block's heap offset, so a write to a
  sub-block cannot land at the start of the shared chunk.
- `UnifiedRegistry::share_identical_backing()` releases a duplicate backing only
  after byte-for-byte proof, matching size, coherent authority, empty dirty
  ranges, generation validation, and no descriptor/command/view/fence/mirror
  dependencies. The duplicate owner record becomes a coherent view of the
  canonical owner. Different contents, GPU authority, dirty state, stale
  generations, and unreadable providers fail closed.
- `MemoryError::ContentMismatch` is distinct from `DirtyPending` and
  `BusyReferences`.
- The synthetic benchmark now materialises four canonical/duplicate pairs of
  zero-filled 17 MiB resources, proves equality, releases the duplicate chunks,
  then withdraws the resulting views before normal reclamation.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 52 passed, 0 failed
  (`core` 10, `gpu` 5, `memory` 31, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-phase1` — 1 recorded run plus
  3 repeated runs, identical allocator counters, 0 failures.

### Measured synthetic results

Run identity is `phase1-synthetic-v2`. Raw log:
`local-kbm/phase1-synthetic-bench-v2.log`, SHA-256
`307AE33DC04D6BFE2FD42800B025629E70722D576B5D0A2187AE204BEB1A34C5`.
Repeat log: `local-kbm/phase1-synthetic-bench-v2-repeat.log`.

For four proven-identical 17 MiB zero-filled pairs:

- duplicate physical bytes released: `71,303,168` bytes (68 MiB) — measured
  synthetic allocator-counter result.
- committed before sharing: `218,103,808`; after sharing: `146,800,640` —
  measured synthetic, from real pooled-provider commit/decommit accounting.
- committed_occupied before sharing: `188,436,928`; after sharing:
  `117,133,760` — measured synthetic.
- equality/release CPU wall time: `56.738 ms` in the recorded run and
  `57.972–62.853 ms` across repeats — measured synthetic release-build time,
  not a gameplay CPU-submission gate result.
- final committed `0`, final heap capacity `0`, duplicate `0` after reclaim —
  measured synthetic.

This is an **achieved reduction in the synthetic workload**, not a game or VRAM
claim. It uses zero-filled resources because that is a deterministic way to
prove byte equality without a D3D12 device. No DXGI/D3D12 query, GPU timing,
FPS, stutter, deployed executable, readiness marker, or game workload was part
of this checkpoint.

## Checkpoint 6 — synthetic GPU adapter boundary

### Implemented

- `victory-reborn-gpu` now depends on `victory-reborn-memory` and exposes
  `SyntheticGpuAdapter`. The adapter coordinates registry materialisation,
  caller-supplied residency, generation-checked descriptors, wait plans,
  queue-specific fence completion, and fence-safe reclamation.
- Descriptor slot generations are explicitly separate from resource
  generations. `bind_descriptor()` returns the slot generation and
  `unbind_descriptor()` requires it. Failed publication releases the registry
  reference instead of leaking a dependency that would block reclamation.
- `DescriptorTable::occupied_slots()` lets adapter tests and benchmarks verify
  that bindings and unbinds are balanced.
- `victory-reborn --bench-adapter` runs a deterministic 16-resource workload
  through the complete adapter boundary without a D3D12 device.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 56 passed, 0 failed
  (`core` 10, `gpu` 9, `memory` 31, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-adapter` — 1 recorded run
  plus 3 repeated runs, identical allocator counters, 0 failures.

### Measured synthetic results

Run identity is `adapter-synthetic-v1`. Raw log:
`local-kbm/phase1-adapter-bench-v1.log`, SHA-256
`9F6823B3E85DF044BC3F7B7E80D8D19515A9D9D4EC7B125B2AF7B4EB6D1F7A87`.
Repeat log: `local-kbm/phase1-adapter-bench-v1-repeat.log`, SHA-256
`EFE58F84A492C79D18D2A0A855BC1B9AE36331E5A018EE304278D41E6B8A3E66`.

For 16 synthetic 64 KiB resources:

- setup wall time: `0.041–0.052 ms` across 4 runs — measured synthetic.
- descriptors bound: `16`, wait plans: `16`, resident resources: `16` —
  measured synthetic.
- logical resident bytes: `1,048,576`; pooled committed bytes: `4,194,304`;
  committed occupied bytes: `1,048,576` — measured synthetic. Committed bytes
  exceed logical resident bytes because the pool commits whole blocks; this is
  not a VRAM measurement.
- reclaimed logical bytes: `1,048,576`; empty heap bytes returned:
  `4,194,304`; final committed, resident resources, descriptors, and heap
  capacity: `0` — measured synthetic.
- reclaim wall time: `0.019–0.029 ms` across 4 runs — measured synthetic.

This is still a synthetic source-level checkpoint. No real D3D12 device, DXGI
query, game workload, FPS, stutter, deployed executable, readiness marker, or
settings change is part of it.

## Checkpoint 7 — bounded predictive streaming

### Implemented

- `gpu::stream::{StreamPlanner, StreamPolicy, StreamDecision}` records bounded
  texture/geometry use history and emits deterministic, capped prefetch and
  deload-candidate decisions. History eviction is oldest-observation first;
  speculative bytes are capped independently of mandatory reserves.
- Prediction claims suppress deload candidates. Over-budget local-used input
  suppresses prefetch while retaining deload candidates.
- `SyntheticGpuAdapter` now owns the planner, requires authoritative
  `local_used` before planning, and separates planner claims from registry
  dependencies. A candidate still has to pass registry `claim_reclaim()`,
  generation, reference, and fence checks before finalisation.
- `victory-reborn --bench-stream` exercises 8 periodic textures, 4 idle
  geometries, 8 prefetch decisions, and fence-safe deload of the idle set.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 63 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 6, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-stream` — 1 recorded run
  plus 3 repeated runs, identical allocator counters, 0 failures.

### Measured synthetic results

Run identity is `stream-synthetic-v1`. Raw log:
`local-kbm/phase1-stream-bench-v1.log`, SHA-256
`E278C5590E58C4830ACFE0FDC2BCB544FB6B41F5F491ADD00B8BED588B09D85F`.
Repeat log: `local-kbm/phase1-stream-bench-v1-repeat.log`, SHA-256
`9A8D4A8A902F7852E9FFA6CB659E8F92928910A56AA3D0B6A20F96EEA92B7ED3`.

- prefetch plan wall time: `0.005–0.012 ms` across 4 runs — measured synthetic.
- prefetch decisions: `8` of 8 periodic resources; speculative cap
  `134,217,728` bytes — measured synthetic policy counters.
- deload plan wall time: `0.002 ms` across all 4 runs — measured synthetic.
- deload candidates, claims, and reclaimed logical bytes: `4` and `262,144`
  bytes — measured synthetic.
- resident resources before/after deload: `12` → `8`; committed occupied bytes
  `786,432` → `524,288` — measured synthetic.
- pooled committed bytes stayed `4,194,304` because remaining resources are
  still resident; it is not a freed-byte claim — measured synthetic.

This checkpoint validates policy and ownership only. It does not implement
texture I/O, a real D3D12 device, camera/zone prediction, sampled feedback,
or a gameplay improvement. Classification of the source-derived original
heuristics is **inferred design input**, not a measurement of the rebuilt
system.

## Checkpoint 8 — bounded submission and fence-order settlement

### Implemented

- `runtime::submission::{SubmissionQueue, SubmissionBatch, SubmitItem}` models one
  native submission frame at a time with explicit queue-tagged fences, bounded
  in-flight batches, item/byte limits, and rejected-operation counters.
- `complete()` accepts only the exact fence at the head of flight. A later
  matching fence returns `CompletionOutOfOrder`; a wrong queue or serial returns
  `UnknownFence`. This preserves submission-order settlement for deferred writes
  and retirement without waiting on a real device.
- Displayed/FG frames are excluded from submission frames by design. The
  benchmark records this explicitly instead of inventing displayed-frame work.
- `victory-reborn --bench-submission` submits `64` native frames, settles them in
  order, and verifies batch identity, fence identity, bounded in-flight depth,
  zero rejections, and empty final flight.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 69 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 12, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-submission` — 1 recorded run
  plus 3 repeated runs, identical counters, 0 failures.

### Measured synthetic results

Run identity is `submission-synthetic-v1`. Raw log:
`local-kbm/phase4-submission-bench-v1.log`, SHA-256
`A5A2D1ADD3E90D1C803B27DCB534493845279D8FDC2FAAD975E449DBDE72EDFE`.
Repeat log: `local-kbm/phase4-submission-bench-v1-repeat.log`, SHA-256
`270E3C317B274F29269FB0DF275892DFC6873415455155D7239B0E10670B0C9C`.

- submission loop wall time: `0.027–0.041 ms` across 4 runs — measured synthetic.
- native frames submitted and completed: `64` / `64`; rejected: `0` — measured
  synthetic counters.
- limits: `2` in-flight, `512` items, `262,144` bytes per frame; observed peak
  in-flight: `2` — measured synthetic policy counters, not device capabilities.
- fence order matched batch, frame, and serial identity: `true`; final in-flight:
  `0` — measured synthetic contract check.

Checkpoint committed locally as `f52a729`; no push or deploy is part of it.

This checkpoint is an ownership/contract model. It does not create a D3D12 queue,
call `ExecuteCommandLists`, signal a hardware fence, measure present latency, or
claim FPS/stutter improvement. The original host, queue, fence, Streamline, and
AutoTune sources were read as source facts and used only as inferred design
input; no original runtime behaviour was measured here.

## Checkpoint 9 — synthetic present and FG-input policy

### Implemented

- `runtime::present::{PresentPlanner, PresentPolicy, FramegenInput, PresentPlan}`
  models native presents, bounded FG inputs published in submission order, and
  the fence that produced each input.
- A present consumes a FG input only when that input's frame matches the current
  native frame. Older inputs are discarded; a present without a fresh input
  clears tags and displays one native frame.
- Displayed frames are counted by `PresentPlanner` only. They never open a
  `SubmissionQueue` frame or enter native frame statistics.
- `PresentTiming` uses optional caller-supplied microsecond fields; `None`
  remains unavailable and is never replaced by a policy value.
- `victory-reborn --bench-present` couples `16` FG presents, one no-FG present,
  and bounded native submission, verifying displayed-frame counts and empty
  final queues.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 74 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 17, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-present` — 1 recorded run
  plus 3 repeated runs, identical counters, 0 failures.

### Measured synthetic results

Run identity is `present-synthetic-v1`. Raw log:
`local-kbm/phase5-present-bench-v1.log`, SHA-256
`90016180A7C9DEAE5CEC0105AF06340883261C97090544313A0F96BEB565162D`.
Repeat log: `local-kbm/phase5-present-bench-v1-repeat.log`, SHA-256
`AD971695E2C9CEB4ECB5BD988FBCC0ACE64AD08EABBEB84B1AF113FA9B93EA74`.

- present/submission loop wall time: `0.009–0.012 ms` across 4 runs — measured
  synthetic CPU loop time.
- native presents: `17`; FG presents: `16`; no-FG present: `1` — measured
  synthetic policy counters.
- displayed frames counted: `33`; displayed frames submitted: `0` — measured
  synthetic contract check.
- rejected FG inputs: `0`; stale inputs cleared: `0`; pending inputs after run:
  `0` — measured synthetic counters.
- native submissions/completions: `17` / `17`; peak in-flight: `2`; final
  in-flight: `0` — measured synthetic counters.
- FG multiplier: `2`; max pending inputs: `8` — source-defined policy, not a
  measured device capability.

Timing fields in the benchmark were injected by the harness and are labelled as
such. This checkpoint does not call DXGI, Streamline, or a swap chain, and it
does not measure real present latency, FPS, stutter, VRAM, or gameplay. Original
`queue.rs`, `host.rs`, `streamline.rs`, and `frame.rs` behavior is source-derived
**inferred design input**, not a runtime measurement of the original build.

## Checkpoint 10 — four-mode AutoTune policy

### Implemented

- `runtime::autotune::{AutoTunePlan, ConsoleProfile, UpscaleQuality,
  FramegenKind}` models the four launcher modes without applying settings.
- `plan_for_preset()` maps quality/balanced to Series X and performance/dog-shit
  to Series S, with 1440 native for quality and 1080→1440 for the other modes.
- All four modes retain a `30` native cap and `2x` frame multiplier in the menu
  policy; FG capability selects `auto` DLSS or `fsr` without changing the cap.
- `recommend_preset()` follows source-derived small-host rules; budgets come from
  `RebuildConfig` and remain policy bounds.
- `victory-reborn --bench-autotune` prints all four plans and the recommendation,
  asserts their invariants, and applies no settings.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 80 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 23, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-autotune` — 1 recorded run
  plus 3 repeated runs, identical plan values, 0 failures.

### Measured and source-derived results

Run identity is `autotune-synthetic-v1`. Raw log:
`local-kbm/phase6-autotune-bench-v1.log`, SHA-256
`9D43CC82D30254EC5EADAF700612C352B071EFB668DF684AD0FDB225836E47C7`.
Repeat log: `local-kbm/phase6-autotune-bench-v1-repeat.log`, SHA-256
`2DEF85F1BB48335CAF20685B39757F48BA60BC3CA000CA032D85961F12D8B984`.

- planning wall time: `0.018–0.021 ms` across 4 runs — measured synthetic CPU
  loop time.
- modes emitted: `4`; recommendation for the declared primary target:
  `performance` — measured synthetic policy output.
- native cap `30`, displayed cap `60`, frame multiplier `2` for all four modes —
  source-derived policy, not FPS measurements.
- committed budget `10,737,418,240`, shared budget `2,147,483,648` for all four
  modes; upload ring `268,435,456 / 201,326,592 / 134,217,728 / 100,663,296`
  by mode — source-derived policy bounds, not measured memory.

No settings, environment variables, readiness markers, deployed files, or game
processes were touched. Original launcher `play.rs` rules were source facts used
as inferred design input; no original runtime behavior was measured here.

## Checkpoint 11 — bounded synthetic frame-loop dispatcher

### Implemented

- `runtime::frame_loop::{FrameLoop, FrameLoopInput, FrameLoopOutcome, GateStatus}`
  orders one native frame at a time: AutoTune plan, FG preflight, submission
  preflight, native submission, FG input publication, present, native-only
  frame statistics, and explicit head-of-flight fence settlement.
- `SubmissionQueue::preflight_items()` and `PresentPlanner::preflight_submitted()`
  reject oversized item lists or unavailable FG input slots before a submission
  frame opens, so a rejected frame cannot poison the queue.
- Displayed/FG frames remain present-only. They never open a `SubmissionQueue`
  frame or enter `FrameStats`.
- `FrameLoop::evaluate_gate(None)` returns `Unavailable`. The dispatcher never
  supplies a sample, threshold, or default to make a gate pass.
- `victory-reborn --bench-frame-loop` runs `16` synthetic native frames with a
  bounded two-frame in-flight window, settles every fence in order, and reports
  the gate as unavailable.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 88 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 31, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-frame-loop` — 1 recorded run
  plus 3 repeated runs, identical contract counters, 0 failures.

### Measured synthetic results

Run identity is `frame-loop-synthetic-v1`. Raw log:
`local-kbm/phase7-frame-loop-validation-v1.log`, SHA-256
`0B4861A6A50209201F9932629005D7E1BEB0B165DF0252A355A13006BE403FDE`.
Stress log: `local-kbm/phase7-frame-loop-concurrent-stress-v1.log`, SHA-256
`959B8BDFB3F661AD88B96923B541206F1866E428BB22890F2BB5DB16E0EF566F`.
Bench log: `local-kbm/phase7-frame-loop-bench-v1.log`, SHA-256
`68BD001FC4F9E400CE8BBBD128F916DFC258BA2DC1A8A72BF6A2922B879BDEF1`.
Repeat log: `local-kbm/phase7-frame-loop-bench-v1-repeat.log`, SHA-256
`53A711D64C1D6A05AD40FE42D9F83C6A265DB3FE49C1E43424F307502D088212`.

- dispatcher loop wall time: `0.007–0.009 ms` across 4 runs — measured synthetic
  CPU loop time.
- native frames run and settled: `16` / `16`; rejected frames: `0`; rejected
  settlements: `0` — measured synthetic counters.
- submissions submitted and completed: `16` / `16`; final in-flight: `0`;
  observed peak in-flight: `2` — measured synthetic counters and policy bound.
- present counters: `16` native presents, `16` FG presents, `32` displayed
  frames counted, `0` displayed frames submitted — measured synthetic contract
  check.
- native frame samples: `16`; injected sample p50 `16.750 ms`, p99 `17.500 ms`,
  max `17.500 ms` — measured synthetic statistics from caller-injected values,
  not hardware frame timing.
- gate status: `Unavailable` with `0` evaluations and `0` gate failures — measured
  fail-closed behavior; no gate pass is claimed.
- worker budget: shader `4`, stream `3`, reclaim `1`, total `8` — derived from
  `RebuildConfig` and `HardwareProfile`, not a measured thread count.

This checkpoint does not create a D3D12 device, query DXGI, call Streamline,
touch a swap chain, apply settings, or launch the game. No gameplay FPS, VRAM,
stutter, or readiness result is claimed.

## Checkpoint 12 — pure synthetic launcher/handoff model

### Implemented

- `runtime::launcher::{LauncherModel, LaunchVerdict, LaunchBlock, LauncherStats}`
  consumes an AutoTune plan, frame-loop counters, and a caller-supplied gate
  status to produce an in-memory handoff verdict.
- `LaunchBlock` reports `NoPlan`, `GateUnavailable`, `GateFailed`,
  `NoSyntheticFrames`, `RejectedFrames`, `RejectedSettlements`, and
  `ModeMismatch`. `decide()` collects all applicable blocks instead of hiding
  later diagnostics behind an early return.
- `SyntheticReady` requires a selected plan, an evaluated gate with no failures,
  observed native frames, zero rejected frames, zero rejected settlements, and
  a matching expected mode. It is a policy verdict only: no process starts, no
  settings or environment variables are written, and no readiness marker or
  deployed file is touched.
- `GateStatus::default()` is `Unavailable`, preserving fail-closed behavior for
  a launcher that has not observed a gate sample.
- `victory-reborn --bench-launcher` runs `16` synthetic native frames through the
  frame loop, then shows both the unavailable-gate block and a synthetic-ready
  verdict from a caller-supplied gate sample. Neither path launches anything.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 94 passed, 0 failed
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-launcher` — 1 recorded run
  plus 3 repeated runs, identical contract counters, 0 failures.

### Measured synthetic results

Run identity is `launcher-synthetic-v1`. Raw log:
`local-kbm/phase8-launcher-validation-v1.log`, SHA-256
`54B0A662AD80611B7440DC3DD9775617B8ADA5519AE2C40FE09DF79AE519BF77`.
Stress log: `local-kbm/phase8-launcher-concurrent-stress-v1.log`, SHA-256
`F40FD3EB245D59439153477D6C368A166736A81D003FB344F38F9CC300E1256B`.
Bench log: `local-kbm/phase8-launcher-bench-v1.log`, SHA-256
`0A38B7D1DB08556FF09890CE1BC40CBC122AC8903653BB7BB85F2A5FD8C45112`.
Repeat log: `local-kbm/phase8-launcher-bench-v1-repeat.log`, SHA-256
`DAC47688CCE1823E20B22503B9616BD62DCD7F75658F1E25E0B59FBC1E535BDA`.

- unavailable gate: `1` blocked verdict with `1` block — measured fail-closed
  behavior; no verdict was synthesized from a missing sample.
- synthetic-ready verdict: preset `performance`, native cap `30`, displayed cap
  `60`, `process_started=false`, `settings_written=false`,
  `readiness_touched=false` — measured in-memory result; caps are source-derived
  policy, not measured FPS.
- launcher stats: `2` decisions, `1` blocked, `1` synthetic-ready, `1` plan
  selection, `2` gate observations, `1` frame observation — measured synthetic
  counters across 4 identical runs.
- gate sample used for the ready path is caller-supplied and synthetic; it is
  not a measured gate pass and authorizes no launch.

This checkpoint does not create a D3D12 device, start a game process, write
settings or environment variables, change a readiness marker, replace a deployed
file, or deploy anything. No gameplay FPS, VRAM, stutter, or readiness result is
claimed.

## Checkpoint 13 — classified run-identity contract

### Implemented

- `core::run_identity::{NumberClass, LabeledValue, ClassCounts, RunIdentity}`
  requires eight context fields: commit, working tree, executable hash,
  settings, hardware, driver, workload, and gate config.
- Each field is a `LabeledValue` with an explicit `Measured`, `Derived`,
  `Estimated`, `Inferred`, or `Unavailable` class and a source string. A class
  cannot be promoted by defaulting; `Unavailable` has no value.
- `is_fully_identified()` requires all fields present and none unavailable.
  `missing_fields()`, `unavailable_fields()`, and `class_counts()` report the
  exact gap instead of fabricating context.
- `victory-reborn --bench-run-id` reads no external context. The empty identity
  reports `8` missing fields; the explicit identity reports `8` unavailable
  fields, `0` measured fields, and `fully_identified=false`.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 98 passed, 0 failed
  (`core` 14, `gpu` 16, `memory` 31, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --bench-run-id` — 1 recorded run plus
  3 repeated runs, identical contract counters, 0 failures.

### Measured synthetic results

Run identity is `run-identity-contract-v1`. Raw log:
`local-kbm/phase9-run-id-validation-v1.log`, SHA-256
`CE5BC4C1390D37FF848ED731A495C8C81636FBC0BED2F56109BCD1EB542E4FF7`.
Stress log: `local-kbm/phase9-run-id-concurrent-stress-v1.log`, SHA-256
`EE3F9BCA8722E1DDE98FE48A17627A4189C6C4A9B10EC4C2CF08F5DE8927DD6A`.
Bench log: `local-kbm/phase9-run-id-bench-v1.log`, SHA-256
`C8737FC9705723A9F778AFDD9E50625B76574C6E70D76071FC5E71E66D4B896D`.
Repeat log: `local-kbm/phase9-run-id-bench-v1-repeat.log`, SHA-256
`F26C8C1A943F31E6096D4897E345DE9BF6315885054D7638B4AAB8595250A33D`.

- empty identity: `8` missing fields, `0` unavailable fields,
  `fully_identified=false` — measured in-memory contract check.
- explicit identity: `8` unavailable fields, counts total `8`, measured `0`,
  `fully_identified=false` — measured fail-closed check; no context invented.
- classification counts across 4 identical runs: `0` measured, `0` derived,
  `0` estimated, `0` inferred, `8` unavailable. This is a synthetic fixture,
  not a hardware or deployed-run identity.

This checkpoint reads no git state, executable hash, settings, hardware, driver,
workload, or gate configuration. It does not launch the game or change any
deployed file.

## Checkpoint 14 — standalone real D3D12 device probe

### Implemented

- New `victory-reborn-d3d12` crate confines unsafe Windows API calls to one
  boundary. The core, memory, GPU, and runtime crates remain
  `#![forbid(unsafe_code)]`.
- `detect_device()` creates a real `ID3D12Device` on the first non-software DXGI
  adapter accepting `D3D_FEATURE_LEVEL_12_0`, and reports DXGI adapter identity,
  capacity fields, LUID, node count, and device creation wall time.
- `victory-reborn --hw-device` is opt-in. Default tests and synthetic benchmarks
  create no device. The probe creates and drops a device only; it opens no
  swap chain, heap, resource, queue, descriptor, game process, or deployed file.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 101 passed, 0 failed
  (`core` 14, `d3d12` 3, `gpu` 16, `memory` 31, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-device` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured hardware results

Raw log: `local-kbm/phase10-hw-device-validation-v1.log`, SHA-256
`C14105F2C1805E51796F5FAF9C75837780FC8D734311DAF472E83FD54EB74815`.
Stress log: `local-kbm/phase10-hw-device-concurrent-stress-v1.log`, SHA-256
`1074A323C3EAE0926BC07E276919FB0319760672B0846E25DF5BACB2FFEFF6B5`.
Bench log: `local-kbm/phase10-hw-device-bench-v1.log`, SHA-256
`F3CE09B4F7F0DBBDCDD56AD3E95CC9F8BF5784239C7C824A8979F0ECB6B70860`.
Repeat log: `local-kbm/phase10-hw-device-bench-v1-repeat.log`, SHA-256
`48C0291E5D1DF1477EA88E86E84C59139614B26A0F331E59C4804FFD61891DFB`.
Release executable SHA-256:
`B8424D1E1FE733C0289792D602E1853AFE02C14F9DE0FC126FF882AA3CF52BF0`.

- Adapter: `NVIDIA GeForce RTX 3060`, index `0`, vendor `0x000010DE`, device
  `0x00002504`, LUID `00000000:0000CEAF`, node count `1` — measured.
- DXGI capacity fields: dedicated video `12,701,401,088` bytes, dedicated
  system `0` bytes, shared system `8,508,219,392` bytes — measured adapter
  capacities, not current usage or free VRAM.
- Accepted requested feature level `0x1200` — measured requested-and-accepted.
- Device creation wall time: `298.313 ms` recorded; repeats `184.608`,
  `182.469`, `194.773 ms` — measured `std::Instant`, not frame timing.
- Resource sample after probe: C free `20.96 GB`, D free `684.30 GB`, free
  physical RAM `5.52 GB`, visible RAM `15.85 GB` — measured.

No FPS, frame pacing, stutter, current VRAM usage, tessellation, Streamline, or
gameplay result is claimed by this checkpoint. Checkpoint `4b298be` is preserved
as the parent of this work on `rebuild-from-scratch`; this checkpoint was
committed as `0f10b94`.

## Checkpoint 15 — process-scoped video-memory query

### Implemented

- `RealDevice` now holds an `IDXGIAdapter3` obtained by LUID from the same DXGI
  factory used for device creation.
- `RealDevice::query_video_memory()` calls `QueryVideoMemoryInfo` for the local
  and non-local segment groups and returns budget, current usage,
  available-for-reservation, and current reservation for both.
- `victory-reborn --hw-memory` is a separate opt-in probe. It reports adapter
  facts, process-scoped memory values, device creation wall time, and query wall
  time. `--hw-device` behavior is unchanged.
- Report strings explicitly state `class=measured scope=process
  source=dxgi_query_video_memory_info`; no total-GPU, free-VRAM, saving, FPS, or
  stutter claim is emitted.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 103 passed, 0 failed
  (`core` 14, `d3d12` 5, `gpu` 16, `memory` 31, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-memory` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured hardware results

Raw log: `local-kbm/phase10-hw-memory-validation-v1.log`, SHA-256
`31AEC6CFE3D9F8D6A56D46D40BFD763ECDE1C5AA7A7D2A1812A0A3AC33CD944A`.
Stress log: `local-kbm/phase10-hw-memory-concurrent-stress-v1.log`, SHA-256
`257D1E830607E590662D70FA1418E5CD89EDE9922254B4889BECC29C1501FA35`.
Bench log: `local-kbm/phase10-hw-memory-bench-v1.log`, SHA-256
`47B7E793A09C93360AD24972B911D545E129B36D870F6E587230003303715986`.
Repeat log: `local-kbm/phase10-hw-memory-bench-v1-repeat.log`, SHA-256
`E86732752E4EA931B38E03E6A9B2B8CF75F336FCD274666E14540BB7CD81F6EE`.
Release executable SHA-256:
`46604BBE5E781D3BC2F24F89B0F84C5BF62643E5D4096FDB1BD4562E38F5643D`.

Across all 4 runs:

- Dedicated process budget `11,896,094,720` bytes, current usage `7,778,304`
  bytes, available for reservation `6,082,265,088` bytes, current reservation
  `0` bytes — measured process-scoped DXGI accounting.
- Shared process budget `7,814,372,967` bytes, current usage `7,938,048`
  bytes, available for reservation `4,041,404,211` bytes, current reservation
  `0` bytes — measured process-scoped DXGI accounting.
- Device creation wall time `165.319–213.016 ms`; query wall time
  `0.005–0.009 ms` — measured `std::Instant`, not frame timing.
- Resource sample after probe: C free `20.95 GB`, D free `684.29 GB`, free
  physical RAM `6.07 GB`, visible RAM `15.85 GB` — measured.

These process-scoped values are not comparable to the `71,303,168`-byte
synthetic allocator saving; that number came from in-memory CPU/backing
counters, not DXGI. No gameplay FPS, VRAM increase/reduction, or stutter result
is claimed.

## Checkpoint 16 — real D3D12 heap-backed buffers

### Implemented

- `victory-reborn-d3d12::heap` creates a real `ID3D12Heap` with
  `D3D12_HEAP_TYPE_DEFAULT` and `D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS`.
- `GetResourceAllocationInfo` supplies measured allocation size and alignment;
  the aligned stride and heap size are derived with checked arithmetic.
- `RealHeap::place_buffer()` creates real `ID3D12Resource` objects placed at
  aligned offsets and keeps the heap handle alive for each resource.
- `victory-reborn --hw-heap` is opt-in. It places four 1 MiB buffers in one real
  heap, queries process-scoped DXGI usage before, after heap creation, and after
  release, and labels deltas as derived.
- One heap backing four resources is reported as heap placement only, not
  byte-for-byte content deduplication.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 106 passed, 0 failed
  (`core` 14, `d3d12` 8, `gpu` 16, `memory` 31, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-heap` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured and derived hardware results

Raw log: `local-kbm/phase10-hw-heap-validation-v1.log`, SHA-256
`C09F841CE3791710C5A88473EBC4A4C70F6BA8140FE76F559F3F0B13165BB7A1`.
Stress log: `local-kbm/phase10-hw-heap-concurrent-stress-v1.log`, SHA-256
`619E6DA1E8819C99EF9ECB4355B21E68D526B770E0DDB27D5922110B41CABEC7`.
Bench log: `local-kbm/phase10-hw-heap-bench-v1.log`, SHA-256
`5A5DB7CDB5479345ABA3B83BF2B6DE2D76040A267248C0B43AF5ED39D17610E3`.
Repeat log: `local-kbm/phase10-hw-heap-bench-v1-repeat.log`, SHA-256
`3AE9CFCD7F31D2E1FBFC6294A4161EE2F777F155DF75D1D85325560751B98C69`.
Release executable SHA-256:
`47276397E7C1E8C64AB117931A8DBD086882284B7505AB33F00EC582FDA90C79`.

Across all 4 runs:

- D3D12 allocation size `1,048,576` bytes and alignment `65,536` bytes —
  measured from `GetResourceAllocationInfo`.
- Derived stride `1,048,576` bytes and heap size `4,194,304` bytes; four
  successful `CreatePlacedResource` calls in one heap — derived layout and
  measured successful API calls.
- Dedicated process usage rose by `4,194,304` bytes after heap creation and
  returned to the `7,778,304`-byte baseline after release; shared usage delta
  was `0` bytes — measured stage values with derived deltas.
- Heap creation wall time `0.509–3.857 ms`; placing four buffers took
  `0.046–1.363 ms` — measured `std::Instant`, not frame timing.
- Resource sample after probe: C free `20.95 GB`, D free `684.29 GB`, free
  physical RAM `5.70 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect these resources to `UnifiedRegistry`, queues,
fences, uploads, a swap chain, or a game. It does not claim FPS, stutter,
content deduplication, or a gameplay VRAM improvement.

## Checkpoint 17 — registry authority over real D3D12 backing

### Implemented

- `victory-reborn-d3d12::backing` implements `BackingProvider` with one real
  default heap and one placed `ID3D12Resource` per committed backing.
- `UnifiedRegistry` retains sole authority over identity, authority state, dirty
  ranges, views, fences, reclaim claims, and generation bumps. New read-only
  `record()` and `with_backing()` diagnostics expose snapshots without mutable
  provider access.
- The provider returns `NotBacked` for CPU writes and fails content equality
  closed with `false` because no verified readback exists.
- `victory-reborn --hw-registry` is opt-in. Four registry-owned 1 MiB resources
  are materialised onto real D3D12 backing, reclaimed through claim/finalize
  with generation revalidation, and measured with process-scoped DXGI queries.
- The probe explicitly reports that no GPU submission exists, so no external
  fence wait is required. It does not invent a queue, fence, upload, or swap
  chain.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 108 passed, 0 failed
  (`core` 14, `d3d12` 9, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-registry` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured, derived, and policy-result hardware evidence

Raw log: `local-kbm/phase10-hw-registry-validation-v1.log`, SHA-256
`9FB464AE8BFDFF8D8FC2D8E68C6A63071F079441C9FB644A1D77A8302994C231`.
Stress log: `local-kbm/phase10-hw-registry-concurrent-stress-v1.log`, SHA-256
`C0C620B9771197EEDAA030382F2D912E2540A73E75634EB8CB79F2B728222833`.
Bench log: `local-kbm/phase10-hw-registry-bench-v1.log`, SHA-256
`95E78840AF94B8970102A7EA25AA5CFA3DD3313C220F6A970196608EC1118955`.
Repeat log: `local-kbm/phase10-hw-registry-bench-v1-repeat.log`, SHA-256
`D1A73B9320507327EF83C4942414FB706680286505E886C7864132E78BB70C27`.
Release executable SHA-256:
`E01704FB9A92E4C75B2E6959258861B85CA9F45A8AE1B76BA2CA9A35561C82C2`.

Across all 4 runs:

- Four registry materialise calls produced four real D3D12 resource handles and
  `4,194,304` tracked committed bytes — measured.
- Dedicated process usage rose from `7,778,304` to `11,972,608` bytes, a derived
  delta of `+4,194,304`; shared usage delta was `0` — measured stage values with
  derived deltas.
- Registry claim/finalize reclaimed `4,194,304` bytes in four claims; the stale
  handle was rejected after generation bump — measured.
- Dedicated process usage returned to `7,778,304` bytes after release, a derived
  delta of `0`; tracked committed bytes returned to `0` — measured.
- Content equality returned `false` without readback — policy result, not a
  claim that the resources differ in content.
- Registry commit wall time `1.337–1.735 ms` — measured `std::Instant`, not
  gameplay frame timing.
- Resource sample after probe: C free `20.95 GB`, D free `684.25 GB`, free
  physical RAM `6.24 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect command queues, queue-scoped fences, uploads,
a swap chain, Streamline/FSR, or a game. It does not claim FPS, stutter,
deduplication, or a gameplay VRAM improvement.

## Checkpoint 18 — real command queues and queue-scoped fences

### Implemented

- `victory-reborn-d3d12::queue` creates real `ID3D12CommandQueue` objects for
  direct/graphics, compute, and copy types.
- Each `RealCommandQueue` owns one real `ID3D12Fence`; signals and waits are
  queue-local. No queue uses another queue's fence value.
- `victory-reborn --hw-queues` is opt-in. It creates all three queues, signals
  graphics first to prove the other two fences remain at `0`, then signals and
  waits on each queue with a bounded two-second timeout.
- No command allocator, command list, command submission, swap chain, or game
  process is created. The probe reports `submitted_command_lists=0`.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 110 passed, 0 failed
  (`core` 14, `d3d12` 11, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-queues` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured hardware evidence

Raw log: `local-kbm/phase10-hw-queues-validation-v1.log`, SHA-256
`0A97C1232D1CEB80829831F42F98BD1CA5183D74A0FE0776B4559625C2ADC0CD`.
Stress log: `local-kbm/phase10-hw-queues-concurrent-stress-v1.log`, SHA-256
`813680ABDE52699D452D0B0E6984E61B9163CD51897951B5C65DA9DFBE6705AF`.
Bench log: `local-kbm/phase10-hw-queues-bench-v1.log`, SHA-256
`463B0DF69B65B386F02CCB32536E6C571AEA0CB1D23C8532B23CDE922DD42E94`.
Repeat log: `local-kbm/phase10-hw-queues-bench-v1-repeat.log`, SHA-256
`7A784DED915DD4029FBDE8FB188B5CD58245D31F5A197A779FB15DFDFC1B1F64`.
Release executable SHA-256:
`FA2EE96493922C4ED6C0CB2835B6956DEA031455402FF348096BA278EA13B410`.

Across all 4 runs:

- Three real command queues and three real fences were created — measured.
- Queue type ordinals were graphics `0`, compute `2`, copy `3`, and node mask
  `0` — measured D3D12 descriptor values.
- A graphics fence signal left compute and copy fences at `0` in `4/4` runs —
  measured queue-fence isolation.
- All three queue-local signals reached observed value `1` and became ready in
  `4/4` runs — measured fence waits, not frame timings.
- Individual waits reported `0.000 ms`; full queue probe wall time was
  `0.026–0.042 ms` — measured `std::Instant`; the individual values are at or
  below timer granularity.
- Resource sample after probe: C free `20.95 GB`, D free `684.24 GB`, free
  physical RAM `6.05 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not submit command lists, connect queues to registry
fences, create a swap chain, or claim FPS, stutter, or gameplay improvement.

## Checkpoint 19 — real CPU-to-GPU upload with verified readback

### Implemented

- `victory-reborn-d3d12::upload` creates an upload-heap buffer, a default-heap
  placed destination, a readback buffer, a copy command allocator, and one copy
  command list.
- The command list records upload → destination, a `COPY_DEST` → `COPY_SOURCE`
  barrier, destination → readback, and a `COPY_SOURCE` → `COMMON` barrier. One
  copy command list is submitted to the queue-local copy queue, followed by one
  queue-local fence signal and a bounded two-second wait.
- Byte equality is asserted only from mapped readback bytes after the fence
  completes. There is no shader work, texture path, swap chain, game process,
  settings write, readiness touch, or deploy.
- `victory-reborn --hw-upload` is opt-in. It submits a deterministic 64 KiB
  pattern that is explicitly not a game asset.
- Probe-local upload resources are dropped after verification. The queue and
  device remain live for the after-query, so the probe explicitly reports
  `release_to_baseline_claimed=false`.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 111 passed, 0 failed
  (`core` 14, `d3d12` 12, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-upload` — 1 recorded run plus
  3 repeated runs, 4 successes, 0 failures.

### Measured hardware evidence

Raw log: `local-kbm/phase10-hw-upload-validation-v1.log`, SHA-256
`62990E649002E77E319E69610AA4277C0A8D13FF907BF44A5D8ACD96CF2904D7`.
Stress log: `local-kbm/phase10-hw-upload-concurrent-stress-v1.log`, SHA-256
`CE42A5FC2D7AA58097FB337343AA7BC1D1E6BACD8661F5C093A04E6ADB635EFA`.
Bench log: `local-kbm/phase10-hw-upload-bench-v1.log`, SHA-256
`771CEAA0A8D16A1FACB187D3C808008C37CBE38A683D1FD5BEB564C491427234`.
Repeat log: `local-kbm/phase10-hw-upload-bench-v1-repeat.log`, SHA-256
`50A417C71ABA427B2DEC79DDF2ACD3112ECE7E56BF88A773640F417666209DC2`.
Release executable SHA-256:
`2F08152CC894BFED6A3CDD4F7A7120902067508D676F17886D5D0C6BA42DDCC3`.

Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, one 64 KiB deterministic payload, one submitted
copy command list, one queue-local fence, one readback comparison. Allocation
stack capture is unavailable in this probe; ownership is source-traced to
`upload_and_verify`, and no game, descriptor, pipeline, shader, or texture cache
path is involved.

Across all 4 runs:

- The RTX 3060 adapter identity, LUID, node count, and feature level matched the
  earlier device probe — measured hardware state.
- One copy command list was submitted in each run, and the queue-local fence
  value `1` was observed as `1` in `4/4` runs — measured.
- Readback verified all `65,536` payload bytes and returned equality `true` in
  `4/4` runs — measured byte comparison of a synthetic pattern.
- Upload probe wall time was `1.847–9.056 ms` — measured `std::Instant`; this is
  a standalone probe duration, not gameplay frame timing.
- Process-scoped dedicated usage was `7,778,304` before the probe and
  `8,830,976` after upload resources were dropped while the queue and device
  remained live; the derived delta was `+1,052,672` in `4/4` runs.
- Process-scoped shared usage was `7,938,048` before and `13,971,456` after;
  the derived delta was `+6,033,408` in `4/4` runs. These are OS process
  accounting values including a live queue/device and possible driver caching;
  they are not proof of retained game VRAM or of a leak.
- Resource sample after probe: C free `20.95 GB`, D free `684.23 GB`, free
  physical RAM `6.74 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect uploads to `UnifiedRegistry` authority, create
a swap chain, measure native gameplay frames, run hardware-aware AutoTune, or
claim FPS, stutter, deduplication, or gameplay VRAM improvement.

## Checkpoint 20 — standalone DXGI swap chain and back buffers

### Implemented

- `victory-reborn-d3d12::swapchain` creates a hidden Win32 window from the
  system `STATIC` class, a real `IDXGIFactory4`, and one flip-discard
  `IDXGISwapChain3` on a real graphics command queue.
- The probe requests a `64 × 64`, two-buffer, `DXGI_FORMAT_R8G8B8A8_UNORM`
  render-target-output chain, then captures one held COM reference per back
  buffer and reads the live DXGI/D3D12 descriptors.
- Back-buffer resources are owned by the swap chain; the probe-held references
  are dropped before the final memory query. No render target view is created.
- No `Present`, command-list submission, rendering, Streamline/FSR hook, game
  process, settings write, readiness touch, or deploy is involved.
- `victory-reborn --hw-swapchain` is opt-in and reports explicit fact/contract
  lines for hidden window state, zero presents, zero submissions, and no
  release-to-baseline claim.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 112 passed, 0 failed
  (`core` 14, `d3d12` 13, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-swapchain` — 1 recorded run
  plus 3 repeated runs, 4 successes, 0 failures.

### Measured hardware evidence

Raw log: `local-kbm/phase10-hw-swapchain-validation-v1.log`, SHA-256
`E7155781DA13D5968F9506653198C9C7B789E58488C9106A393BA8B128CDEA1E`.
Stress log: `local-kbm/phase10-hw-swapchain-concurrent-stress-v1.log`, SHA-256
`4848C2F20F9861CEA531209BA3A572364D9C44EB6A48322CA6273163D343F45D`.
Bench log: `local-kbm/phase10-hw-swapchain-bench-v1.log`, SHA-256
`A96B347DE208C86CBB932F5452B50C8ECF183FCE1E548DE6F6A9CA63C36DFD63`.
Repeat log: `local-kbm/phase10-hw-swapchain-bench-v1-repeat.log`, SHA-256
`F9EB6E4EC19D858A6EC492BB4B2F37D70EC2BD8C0C59E4740D060FA734019FF9`.
Release executable SHA-256:
`D9651CA318B1C937430487A139F3F456C71B4BCDEFE3C0EA9DDEF46B0A1DB445`.

Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, one hidden 64 × 64 window, one two-buffer swap
chain, two `GetBuffer` references, zero presents. Allocation stack capture is
unavailable; ownership and release are source-traced to `SwapChainProbe` and
`ProbeWindow`, and no descriptor, pipeline, shader, texture, or Streamline path
is involved.

Across all 4 runs:

- DXGI reported width `64`, height `64`, format ordinal `28`, sample count `1`,
  quality `0`, buffer usage ordinal `32`, buffer count `2`, scaling ordinal `0`,
  swap effect ordinal `4`, alpha mode ordinal `0`, and flags `0` — measured.
- Two back-buffer handles were obtained in `4/4`; current index was `0`; each
  back-buffer descriptor reported `64 × 64` with format ordinal `28` — measured.
- Zero presents, zero submitted command lists, and zero render target views were
  reported in `4/4` — facts from the standalone probe scope.
- Process-scoped dedicated usage was `12,185,600` before swap-chain creation and
  `12,447,744` while live; derived delta `+262,144` in `4/4` — measured stage
  values plus derived delta.
- Process-scoped shared usage was `23,949,312` before and `24,997,888` while
  live; derived delta `+1,048,576` in `4/4` — measured process accounting.
- After dropping probe-held back-buffer references and the swap chain, dedicated
  usage returned to `12,185,600` (derived delta `0`) while shared usage stayed
  at `24,997,888` (derived delta `+1,048,576`) in `4/4`. No release-to-baseline
  claim is made because the queue, device, and window remained live and the
  shared delta did not return to zero.
- Resource sample after probe: C free `20.94 GB`, D free `684.11 GB`, free
  physical RAM `6.76 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect the swap chain to registry authority, create
render target views, clear or render a frame, call `Present`, measure frame
timing, or claim FPS, stutter, or gameplay VRAM improvement.

## Checkpoint 21 — real render-target clear and presentation

### Implemented

- `victory-reborn-d3d12::present` creates an RTV heap for all swap-chain back
  buffers, one direct command allocator, and one direct command list.
- Each native probe frame transitions the current back buffer
  `PRESENT → RENDER_TARGET`, clears it with the requested RGBA color, transitions
  it back, submits one command list, signals and waits only the graphics
  queue's own fence, then calls DXGI `Present`.
- The command list is explicitly closed once after creation before the first
  allocator reset. The first hardware attempt failed at `ResetCommandAllocator`
  with `0x80004005`; the failed raw log is preserved and the fix is source-traced
  to the initial close.
- `victory-reborn --hw-present` is opt-in and reports measured presentation
  counts, queue-local fence values, `std::Instant` intervals, and explicit
  `gameplay_fps_claim=false`.
- No shader, texture, pipeline, frame-generation input, Streamline/FSR proxy,
  game process, settings write, readiness touch, or deploy is involved.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 114 passed, 0 failed
  (`core` 14, `d3d12` 15, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-present` — 1 recorded success
  plus 3 repeated successes, 4 successes, 0 failures after the allocator fix.

### Measured hardware evidence

Validation log: `local-kbm/phase10-hw-present-validation-v1.log`, SHA-256
`EE81B40B06166F05692411F47BCA912B68F4708A91923C1E11502E98AE3EA23F`.
Stress log: `local-kbm/phase10-hw-present-concurrent-stress-v2.log`, SHA-256
`2D5BB1E2B991E4A03AA5EC39E4EF3128B23680D167C4AF927D2A25479700604F`.
Preserved failed attempt:
`local-kbm/phase10-hw-present-bench-v1-failed-initial-reset.log`, SHA-256
`A0806435C4C6D52EB2F8551C55F4FA4A77F48C71E7FF59D990AC41A609A2F9E6`.
Bench log: `local-kbm/phase10-hw-present-bench-v2.log`, SHA-256
`6DF8163DE6FE49AEAE6FAFF855F7E4B6DC97095BB993A0C684F1FA1C736BB39E`.
Repeat log: `local-kbm/phase10-hw-present-bench-v2-repeat.log`, SHA-256
`43321FD711205FE93856CBE0C83CB76074F2E20D827BDA97803A94D2B21C5614`.
Release executable SHA-256:
`DEECBE444FB0665AB4E304A6C73C6961A20EBC8EEC5E955A5B788423AC7BDA7C`.

Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, one hidden 64 × 64 window, one two-buffer
flip-discard chain, 30 direct command lists, 30 graphics fence signals, and 30
presents. Allocation stack capture is unavailable; ownership is source-traced
to the probe and COM handles, and no shader/pipeline/cache path is involved.

Across all 4 successes:

- `30` presentations and `30` submitted direct command lists were reported;
  graphics fence value `30` was observed as `30` — measured.
- Frame interval mean `32.249–32.415 ms`, p95 `33.350–33.428 ms`, max
  `33.369–33.534 ms`, and minimum `8.306–13.759 ms` — measured from
  `std::Instant`, not gameplay frame time.
- Present wall mean `27.322–30.754 ms` and p95 `28.873–32.171 ms` — measured.
- Whole-sequence wall `969.034–973.901 ms`; derived sequence rate
  `30.804–30.959 Hz` and derived interval rate `30.850–31.009 Hz`. These are
  derived from a standalone clear/present workload, not native gameplay FPS.
- Process-scoped dedicated usage rose from `12,447,744` to `12,709,888` bytes,
  derived delta `+262,144`; shared usage rose from `24,997,888` to
  `28,512,256`–`28,512,256` bytes (one run at `28,119,040`), derived delta
  `+3,121,152`–`+3,514,368`. No release-to-baseline claim is made.
- Resource sample after probing: C free `20.72 GB`, D free `684.07 GB`, free
  physical RAM `6.54 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect RTV/present work to `UnifiedRegistry`
authority, submit registry-owned GPU resources, connect the runtime frame loop,
measure native gameplay frames, evaluate a real gate sample, or claim gameplay
FPS, VRAM improvement, or stutter improvement.

## Checkpoint 22 — registry-owned GPU write and queue-scoped fence authority

### Implemented

- `victory-reborn-d3d12::integration` declares one resource in
  `UnifiedRegistry<D3dBackingProvider>` and commits it only through
  `materialise()`. The registry still owns identity, authority, dirty ranges,
  fence records, lifetime, and reclamation.
- One real copy queue submits two command lists against the registry-owned
  placed resource: a deterministic synthetic upload into the resource, then a
  copy to a probe-local readback buffer. Bytes are compared only from mapped
  readback after the copy queue's own fence completes.
- `submit_gpu_write()` records two `QueueId::COPY` fences. `complete_fence()` is
  called only for that queue and serial after the external fence wait; graphics
  and compute queues are created as negative controls and remain at fence `0`.
- Reclamation follows `claim_reclaim()` → external queue wait →
  `finalize_reclaim()`. The generation check rejects a stale direct reclaim of
  the finalized handle.
- `victory-reborn --hw-registry-gpu` is opt-in and reports labeled measured
  bytes, fence values, queue-local controls, provider counters, ledger values,
  `std::Instant` wall times, and `gameplay_fps_claim=false`.

### Validation performed

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --all-targets` — 115 passed, 0 failed
  (`core` 14, `d3d12` 16, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-registry-gpu` — 1 recorded
  success plus 3 repeated successes, 4 successes, 0 failures.

### Measured hardware evidence

Clippy log: `local-kbm/phase11-hw-registry-gpu-clippy-v1.log`, SHA-256
`976D5E2CA8CB62A41440CA17CDA11AE5EA854A67DEFCD7A88033208893E2758E`.
Validation log: `local-kbm/phase11-hw-registry-gpu-validation-v1.log`, SHA-256
`42F33AEB14FA0F96E35D5432F1BABB6AA94B7E890E339BDBD45C1A5BB115FD6E`.
Stress log: `local-kbm/phase11-hw-registry-gpu-concurrent-stress-v1.log`, SHA-256
`95F0AC5F75FA3A65C4C8A4FC8AD4C9F37B19E72A3682634163E8C4CD28E0EF05`.
Bench log: `local-kbm/phase11-hw-registry-gpu-bench-v1.log`, SHA-256
`DD918FCF9D2ECF5CC7A04ED79A2DFBFF109013C661A380D5274B803DB09C7231`.
Repeat log: `local-kbm/phase11-hw-registry-gpu-bench-v1-repeat.log`, SHA-256
`D9F3572D68F4C25A592658CB942B6C326BD148E751C0B06B3EC36A32461FE65C`.
Release executable SHA-256:
`FD27B3D93D9565A4DADDFBD4423625396B018F936F315ED7F5F796126AFB9068`.

Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, one real copy queue with one queue-local fence,
two real graphics/compute fence controls, one committed placed resource, one
upload buffer, one readback buffer, one copy allocator, and one copy command
list reused for two submissions. Allocation stack capture is unavailable;
ownership is source-traced to the registry, provider, probe, and COM handles.

Across all 4 successes:

- `65,536` synthetic bytes were verified from mapped readback after the copy
  fence; equality was `true` in `4/4` — measured hardware byte equality, not a
  game asset or gameplay content deduplication.
- Copy fence serials `1` and `2` were each observed as their own values; registry
  fences went `0 → 2 → 0`; graphics and compute fences stayed `0 → 0` while
  copy went `0 → 2` — measured.
- One generation-checked reclaim claim finalized `65,536` bytes, and the stale
  direct reclaim was rejected in `4/4` — measured registry/provider bookkeeping;
  not an OS release-to-baseline claim.
- Probe wall times: commit `0.339–0.401 ms`, first submit `0.564–2.224 ms`,
  readback verify `0.178–0.216 ms`, reclaim `0.007–0.009 ms`, total
  `2.139–3.848 ms` — measured from `std::Instant`; not gameplay frame time.
- Process-scoped dedicated usage stayed at `16,576,512` bytes, derived delta
  `0`; shared usage stayed at `46,305,280` bytes from a `44,175,360` baseline,
  derived delta `+2,129,920` in `4/4`. Queues, upload/readback buffers, and
  the device remained live; no release-to-baseline claim is made.
- Resource sample after probing: C free `20.72 GB`, D free `684.05 GB`, free
  physical RAM `6.54 GB`, visible RAM `15.85 GB` — measured.

This checkpoint does not connect registry-owned GPU work to `FrameLoop` or
`SubmissionQueue`, does not present a registry-owned frame, does not feed
AutoTune with measured native frames, does not evaluate a real gate sample, and
does not claim gameplay FPS, VRAM improvement, or stutter improvement.

## Checkpoint 23 — standalone runtime over registry-owned GPU frames

### Implemented

- `victory-reborn --hw-runtime` connects one hardware-detected profile to
  `recommended_plan()`, `FrameLoop`, `SubmissionQueue`, `PresentPlanner`, and
  registry-owned real D3D12 copy frames in one standalone process. No game,
  swap chain, Streamline/FSR proxy, settings write, readiness touch, or deploy
  is involved.
- The profile uses measured available logical threads, measured adapter name,
  and measured DXGI dedicated capacity. Physical cores, total system RAM, and
  FG capability remain explicitly unavailable; no value is inferred for them.
- `RegistryGpuFrameRequest` and `submit_registry_gpu_frame()` produce a
  classified frame record for one `materialise()` → copy-upload → mapped
  readback → queue-local fence wait → `complete_fence()` → claim/wait/finalize
  sequence. `RegistryGpuFrame::report_lines()` labels each result and denies
  gameplay FPS and OS release-to-baseline claims.
- Each native `FrameLoop` item fence is the same `QueueId::COPY` serial used by
  the real frame. Present consumes only the native frame with its producing
  fence; displayed/FG frames remain policy counters only. Head-of-flight
  settlement follows the real fence completion.
- `native_ms` is the previous frame's measured standalone wall time after a
  warm-up frame. This is a measured probe timing input, not a gameplay frame or
  FPS measurement. Present timing fields are absent and stay unavailable.
- Gate sampling calls `evaluate_gate(None)` on every native frame. The gate
  reports `Unavailable`, never a pass, and no measured gate sample is invented.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 116 passed, 0 failed
  (`core` 14, `d3d12` 17, `gpu` 16, `memory` 32, `runtime` 37, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-runtime` — 1 recorded success
  plus 3 repeated successes, 4 successes, 0 failures.

### Measured hardware evidence

Fmt log: `local-kbm/phase12-hw-runtime-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase12-hw-runtime-clippy-v1.log`, SHA-256
`DA8D2C5D29EA280F0946F7EDDA212A2625126B812D51B8BE2C32F93A62BDC0A0`.
Validation log: `local-kbm/phase12-hw-runtime-validation-v1.log`, SHA-256
`CE2A4955C65534EA181F8CFCCA81B0B6E774BAC4A08B5D2F86E95550CE23C3DC`.
Stress log: `local-kbm/phase12-hw-runtime-concurrent-stress-v1.log`, SHA-256
`3ACDD32A2A55C22ABB10301C83B93A8D4BDC1A8A985EF6BD5747D12124943B9F`.
Bench log: `local-kbm/phase12-hw-runtime-bench-v1.log`, SHA-256
`B935842B58322349BDE5718554156E4D6C9E1ECB0C31A2D2F7249BD5FCA9AAEF`.
Repeat log: `local-kbm/phase12-hw-runtime-bench-v1-repeat.log`, SHA-256
`95BF63DFCC7190386B9FFEA3502A47B82E7207B7FD8CBAC9E499D19BECF0E07A`.
Release executable SHA-256:
`30D2A3DF126EBD3C21A3E7BC95B7563418BA2A3102172C80DF1B04BC8DD43B3B`.

Validation was performed at parent commit `541164f` with the checkpoint source
and documentation files modified in the working tree; no commit, push, deploy,
settings change, readiness touch, or game launch occurred during validation.
Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, one real copy queue with one queue-local fence,
one registry-owned 4,096-byte placed resource per native frame, one real
registry frame and one model frame per loop iteration, and 32 native frames.
Allocation stack capture is unavailable; ownership is source-traced to the
registry, provider, probe, frame loop, and COM handles.

Across 4 successes:

- Hardware-informed AutoTune emitted `performance`, series-s, `1080 × 1440`,
  performance upscale, FSR policy, native cap `30`, and displayed target `60`.
  Classification: derived policy from measured logical-thread, adapter-name,
  and dedicated-capacity inputs; not gameplay FPS.
- Frame loop reported `32` native frames, `32` recorded native samples,
  `32` submitted/completed batches, `0` in-flight, `0` rejected submissions,
  `32` head-of-flight settlements, and `0` rejected settlements — measured.
- Native sample percentiles from previous standalone frame wall time were p50
  `2.150–2.379 ms`, p95 `2.593–2.733 ms`, p99 `2.655–7.303 ms`, max
  `2.657–9.341 ms`; direct frame wall range was `1.119–2.822 ms`. Classification:
  measured standalone `std::Instant`, not gameplay frame pacing.
- Real GPU frames verified `32/32` mapped-readback byte equalities, `32/32`
  observed queue-local fences, and `32/32` stale reclaim rejections. Registry
  reclaim finalized `131,072` bytes across the 32 frames. Classification:
  measured hardware equality and registry bookkeeping; not OS release or game
  VRAM savings.
- Present policy counted `32` native presents, `64` policy displayed frames,
  and `32` FG inputs, with `0` pending; actual displayed frames stayed
  unavailable and `streamline_fsr_attached=false`. Classification: derived
  policy counters, not measured FG output.
- Gate sampling reported `0` evaluated samples, `32` unavailable results, and
  `0` failures in each run. Classification: measured fail-closed contract; no
  pass was produced.
- GPU wall range was `0.092–1.741 ms` and total per-frame wall range was
  `0.710–2.439 ms`. Classification: measured standalone probe timing.
- Process-scoped dedicated current usage stayed at `8,830,976` bytes, derived
  delta `0`; shared current usage stayed at `15,036,416` bytes from a
  `12,906,496` baseline, derived delta `+2,129,920` while queues, resources,
  and device remained live. No release-to-baseline claim is made.
- Final registry ledger was committed `0`, occupied `0`, authoritative `0`;
  provider live committed resources `0` and reclaimed `135,168` bytes.
  Classification: measured bookkeeping, not game memory.
- Resource sample after probing: C free `20.72 GB`, D free `684.03 GB`, free
  physical RAM `6.55 GB`, visible RAM `15.85 GB` — measured.

This checkpoint connects a standalone runtime path to registry-owned GPU work
and records measured native probe timings, but it still has no game frame
source, no swap chain in the frame loop, no Streamline/FSR proxy, no measured
gate sample, and no gameplay FPS, VRAM, stutter, or displayed-FPS result.

## Checkpoint 24 — fail-closed labeled gate observation

### Implemented

- `GateField<T>` carries a `NumberClass`, an optional value, and a source. Only
  `Measured` and `Derived` fields with values are usable by the evaluator;
  `Estimated`, `Inferred`, and `Unavailable` fields fail closed.
- `GateObservation` labels all 13 final-gate fields. `evaluate_observation()`
  returns `complete`, `missing_fields`, `failures`, and an optional `sample`.
  An incomplete observation has no `GateSample` and cannot become a pass.
- `FrameLoop::evaluate_gate_observation()` counts an incomplete observation as
  unavailable, records `gate_incomplete_observations`, and never increments
  evaluated samples or failures from missing fields.
- The standalone runtime builds a partial observation from usable fields:
  registry ledger committed bytes (measured), process-scoped DXGI shared usage
  (measured), CPU frame-loop prepare maximum (derived from `std::Instant`),
  native FPS (derived from measured frame walls), p99/p999 (derived from native
  frame stats), 1000 ms frame count (derived), and mapped-readback corruption
  (measured). GPU idle, displayed FPS, copy-back wall, refresh, and unbounded
  growth remain explicitly unavailable.
- A fully labeled test observation evaluates only when every field is usable;
  replacing one field with an `Estimated` value is rejected with that field
  listed as missing.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 119 passed, 0 failed
  (`core` 14, `d3d12` 17, `gpu` 16, `memory` 32, `runtime` 40, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo run --release -p victory-reborn -- --hw-runtime` — 1 recorded success
  plus 3 repeated successes, 4 successes, 0 failures.

### Measured gate evidence

Fmt log: `local-kbm/phase13-gated-runtime-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase13-gated-runtime-clippy-v1.log`, SHA-256
`DA8D2C5D29EA280F0946F7EDDA212A2625126B812D51B8BE2C32F93A62BDC0A0`.
Validation log: `local-kbm/phase13-gated-runtime-validation-v1.log`, SHA-256
`C52CA0D9990E86E46A6232774713C7AB95F83742125691796317F648D035FBFF`.
Stress log: `local-kbm/phase13-gated-runtime-concurrent-stress-v1.log`, SHA-256
`C31B486CC211F4D1146DB06616F42846E52FBD4127830118F047F621B0B3CDAE`.
Bench log: `local-kbm/phase13-gated-runtime-bench-v1.log`, SHA-256
`476E883C6FFC499B14117798E525802C32C2E7398DF85C39B9BC9393CBEE76A5`.
Repeat log: `local-kbm/phase13-gated-runtime-bench-v1-repeat.log`, SHA-256
`2ADE3302183E820A3119F1053AC16800F0CDA7D72FAA4ADFD86868CD442DA44F`.
Release executable SHA-256:
`385B29B74E94CB37723C84CB7F0EAACF1567179DA9472B41A468A459F313D59F`.

Validation was performed at parent commit `b09276c` with the checkpoint source
and documentation files modified in the working tree; no commit, push, deploy,
settings change, readiness touch, or game launch occurred during validation.
Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, 32 native frame-loop iterations, one registry-owned
real D3D12 copy frame per iteration, one partial labeled gate observation after
the frame loop, and no swap chain, FG proxy, or game process. Allocation stack
capture is unavailable; ownership is source-traced to the registry, provider,
probe, frame loop, and COM handles.

Across 4 successes:

- The observation had `8/13` usable fields and `5` unavailable fields in every
  run. Missing fields were exactly `gpu_idle_ms`, `displayed_fps`,
  `copy_back_ms`, `refresh_ms`, and `unbounded_growth` — measured field-label
  result.
- `gate_observation_complete=false`, `gate_observation_sample_provided=false`,
  and `gate_observation_gameplay_claim=false` in `4/4`; no pass was produced.
- Frame-loop gate counters were `0` evaluated samples, `33` unavailable results
  (32 per-frame `None` samples plus one incomplete observation), `1` incomplete
  observation, and `0` failures per run — measured contract result.
- Usable gate fields were committed `0` bytes (measured registry ledger), shared
  GPU `15,036,416` bytes (measured process-scoped DXGI), CPU prepare `1 ms`
  (derived ceiling from measured frame-loop time), native FPS `395–424` (derived
  from measured frame walls), p99 `3–5 ms`, p999 `3–6 ms`, freezes `0` (derived
  from the native 1000 ms count), and corruption `false` (measured mapped
  readback equality). None is a gameplay gate result.
- Native probe percentiles were p50 `2.320–2.485 ms`, p95 `2.802–3.121 ms`,
  p99 `2.941–4.948 ms`, max `2.960–5.745 ms`; direct frame wall range was
  `1.168–3.176 ms`. Classification: measured standalone `std::Instant`, not
  gameplay frame pacing.
- GPU wall range was `0.175–1.875 ms` and total per-frame wall range was
  `0.789–2.626 ms`. Classification: measured standalone probe timing.
- Process-scoped dedicated delta `0` and shared delta `+2,129,920` bytes while
  queues, resources, and device remained live. Classification: derived deltas;
  no release-to-baseline claim.
- Resource sample after probing: C free `20.72 GB`, D free `684.02 GB`, free
  physical RAM `6.64 GB`, visible RAM `15.85 GB` — measured.

This checkpoint proves that partial runtime evidence fails closed and that a
complete observation can only evaluate when every field is explicitly labeled
usable. It does not provide a complete game gate sample, a pass verdict, a
gameplay FPS result, displayed-FPS measurement, or VRAM/stutter improvement.

## Checkpoint 25 — standalone native/display present boundary

### Implemented

- `runtime::present_boundary::{DisplayBoundary, DisplayIntent, DisplayKind}`
  converts one accepted native `PresentPlan` into exactly one native display
  intent plus policy-only FG proxy intents. Every proxy intent reuses the native
  submission fence and cannot open a submission frame, signal a fence, or enter
  native frame statistics.
- Stale or repeated native frame IDs, zero display counts, and FG input fence
  or frame mismatches are rejected before an intent is published. Rejections are
  counted separately from accepted native and proxy intents.
- `d3d12::StandalonePresentSession` owns a reusable RTV heap, allocator, and
  direct command list for one real hidden-window present at a time. It clears
  the current swap-chain back buffer, signals and observes only the graphics
  queue's own fence, calls `Present` once, and returns a classified receipt.
  Back-buffer resources stay swap-chain-owned; displayed/FG presents stay
  unavailable.
- `victory-reborn --hw-runtime-present` correlates each FrameLoop native frame
  and registry-owned copy-frame submission with one standalone graphics-queue
  present. It checks that proxy intents do not change submission counters and
  that the graphics present fence does not advance the copy fence, or vice
  versa.
- The gate observation remains fail-closed. GPU idle, displayed FPS, copy-back
  wall, display refresh, and unbounded growth are still explicitly unavailable;
  no gate sample or pass is produced.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 125 passed, 0 failed
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `victory-reborn.exe --hw-runtime-present` — 1 recorded success and 3 repeated
  successes, 4 successes, 0 failures, recorded exit codes `0`.

### Measured present-boundary evidence

Fmt log: `local-kbm/phase14-hw-runtime-present-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase14-hw-runtime-present-clippy-v1.log`, SHA-256
`FA65FAB30A594FA838EF41E4900F0457E22CB545677535CD65C9BB8175E11125`.
Validation log: `local-kbm/phase14-hw-runtime-present-validation-v1.log`, SHA-256
`1907E44E274FAC33539D707BE389BF4CD2214F63B5CCDEB1A461DA792EC9A8E8`.
Stress log: `local-kbm/phase14-hw-runtime-present-concurrent-stress-v1.log`,
SHA-256
`7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`.
Initial raw bench log: `local-kbm/phase14-hw-runtime-present-bench-v1.log`,
SHA-256 `2E4062F530850F11BBB0B1CE982360C7779E664343FD5A1146619EED8D87211B`.
Recorded bench log with exit code:
`local-kbm/phase14-hw-runtime-present-bench-v2.log`, SHA-256
`640457746DD3479C7E16EF49FF400BD6ED198293ABD2B61CB396A292CC0156B6`.
Repeat log: `local-kbm/phase14-hw-runtime-present-bench-v1-repeat.log`, SHA-256
`D1C9FDA7D4807D6BB0BEDA264D19583F6CBA5A5F327128F64F58D76106F4BD89`.
Release executable SHA-256:
`BE37916BAD23131EF169A50B62A881331390DAE79422322ADA363FB76CF6A5E6`.

Validation was performed at parent commit `6cea19d` with the checkpoint source
and documentation files modified in the working tree; no commit, push, deploy,
settings change, readiness touch, or game launch occurred during validation.
Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
processors; NVIDIA GeForce RTX 3060 driver `32.0.16.2101` dated `2026-10-19`.
Build configuration: Cargo release profile reported as `optimized + debuginfo`.
Scenario: one process per run, 32 native frame-loop iterations, one
registry-owned real D3D12 copy frame per iteration, one hidden 1440 × 1440
flip-discard swap chain with 2 back buffers, one graphics-queue clear/present
per native frame, and no game process. Physical cores, system RAM, FG capability,
actual displayed frames, and allocation stacks are unavailable; ownership is
source-traced to the registry, provider, probe, frame loop, swap chain, and COM
handles.

Across 4 successes:

- Frame loop ran `32` native frames with `32` submissions, `32` settlements, `0`
  rejections, and `0` in-flight batches. Classification: measured in-process
  counters from a standalone probe.
- Registry GPU work had `32/32` mapped-readback byte equalities, `32/32`
  observed copy fences, `32/32` stale reclaim rejections, and `131,072` reclaimed
  bytes. Classification: measured probe bookkeeping, not OS release or game VRAM
  savings.
- The display boundary produced `32` native intents, `32` proxy intents, `0`
  rejected frames, `0` fence mismatches, and `0` proxy submissions.
  Classification: measured contract counters; proxy intents are policy-only and
  not generated FG frames.
- The probe made `32` successful standalone `Present` calls on the graphics
  queue. Copy and graphics fence domains stayed isolated in `4/4` runs.
  Classification: measured DXGI/D3D12 calls and queue-local completed values.
- `streamline_fsr_attached=false`, `fg_kind=policy-proxy-only`,
  `actual_displayed_frames=unavailable`, `displayed_fps_measured=unavailable`,
  and `gameplay_fps_claim=false` in `4/4`. Classification: contract and
  unavailable fields, not measured playback results.
- Native previous-frame-wall percentiles were p50 `33.325–33.330 ms`, p95
  `33.365–33.403 ms`, p99 `33.387–33.531 ms`, max `33.389–33.586 ms`; direct
  frame wall range was `8.556–33.586 ms`. Standalone single-present wall range
  was `5.746–30.305 ms`. Classification: measured `std::Instant`, not gameplay
  pacing, stutter, displayed FPS, or FG timing.
- AutoTune produced `performance`, series-s, `1080 × 1440`, performance upscale,
  FSR policy, native cap `30`, and displayed target `60`. Classification: derived
  policy from measured logical-thread, adapter-name, and adapter-capacity
  inputs; not a measured rate.
- Gate observation had `8/13` usable fields and `5` unavailable fields in every
  run: `gpu_idle_ms`, `displayed_fps`, `copy_back_ms`, `refresh_ms`, and
  `unbounded_growth`. Frame-loop counters were `0` evaluated samples, `33`
  unavailable results, `1` incomplete observation, and `0` failures. No gate
  sample or pass was produced. Classification: measured fail-closed contract.
- Process-scoped dedicated delta was `+35,651,584` bytes and shared delta
  `+4,202,496` bytes while queues, resources, swap chain, and command objects
  remained live. Classification: derived deltas; no release-to-baseline, leak,
  gameplay VRAM, or game-asset claim.
- Resource sample after probing: C free `20.72 GB`, D free `684.01 GB`, free
  physical RAM `6.54 GB`, visible RAM `15.85 GB` — measured.

This checkpoint connects registry-owned GPU work, native submission, a policy-only
FG proxy boundary, and a real standalone DXGI present path. It still has no game
frame source, no Streamline/FSR proxy, no complete gate sample, and no gameplay
FPS, VRAM, stutter, or displayed-FPS result.

## Checkpoint 26 — measured readback wall for the copy-back gate field

### Implemented

- `RegistryGpuFrame` now carries `copy_back_wall_ms`. The timer starts only after
  the producing copy queue's own fence is observed complete and ends after the
  mapped readback comparison and `Unmap`. It measures the CPU-visible
  map/compare/unmap wall; it does not measure GPU copy execution, game-asset
  copy-back, allocation churn, or OS memory release.
- `RegistryGpuFrame::report_lines()` labels that interval as measured with source
  `std-instant-after-queue-fence`. The registry, queue-fence, reclaim, and
  present authority boundaries are unchanged.
- Both hardware gate probes derive `copy_back_ms` from the ceiling of the worst
  measured readback wall in that run. The field is labeled derived with source
  `mapped-readback-cpu-wall-after-fence-ceil`; it is not promoted to measured.
- `gpu_idle_ms`, `displayed_fps`, `refresh_ms`, and `unbounded_growth` remain
  explicitly unavailable. No gate sample, pass, gameplay FPS, displayed FPS,
  stutter result, or VRAM savings claim is produced.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 125 passed, 0 failed
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo build --release -p victory-reborn` — exit code `0`.
- `victory-reborn.exe --hw-runtime` — 4 successes, 0 failures.
- `victory-reborn.exe --hw-runtime-present` — 4 successes, 0 failures.

A first probe attempt used the stale `target/release/victory-reborn.exe` from
CP25 because only debug tests had been rebuilt. Its six raw logs still reported
`copy_back_ms=unavailable` and are failed evidence for CP26; they are preserved
without modification and no number from them is used below. The release binary
was then rebuilt and all six corrected runs reported `copy_back_ms=1 class=derived`
with four missing fields.

### Measured readback and gate evidence

Build log: `local-kbm/phase15-copyback-release-build-v1.log`, SHA-256
`31A59847C1992F648B174F0CD53A097FFE473C73366842857DEAB9E0E22CFB23`.
Fmt log: `local-kbm/phase15-copyback-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase15-copyback-clippy-v1.log`, SHA-256
`70F652DF296E350D363FD7FC8A8B3C94BC9BFFEAB814E2661EB137729392A78C`.
Validation log: `local-kbm/phase15-copyback-validation-v1.log`, SHA-256
`50E71E9BDB8EF956329A37DAAB53F0C659CB4131780FA0AA9E7834501C57B189`.
Stress log: `local-kbm/phase15-copyback-concurrent-stress-v1.log`, SHA-256
`7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`.

Corrected runtime logs: `local-kbm/phase15-copyback-gated-runtime-release-v1.log`
(SHA-256 `3C3A94CC9E73022C61616EBFEAAF91117EAAA30E9F872C69985F13873396D94C`),
`phase15-copyback-gated-runtime-release-v2.log` (SHA-256
`AF0E2B4CDF100F070652DCBFC859C1E0BF51E5C330F6C9CDA4609F02C8F03A96`), and
`phase15-copyback-gated-runtime-release-v1-repeat.log` (SHA-256
`9EE9F649911672FAE91205B37651D6BD6E54EA6F0F377602F51D08C4E1E420E0`).
Corrected present logs: `local-kbm/phase15-copyback-present-release-v1.log`
(SHA-256 `8689DC33DF30E54AAAEB330CB327031EB6F678926161685D16A0A24BBEE78D8A`),
`phase15-copyback-present-release-v2.log` (SHA-256
`55BD505111F7B03458AE84F59437C5D5560C48E7929919E20296E2BF925A3555`), and
`phase15-copyback-present-release-v1-repeat.log` (SHA-256
`2C83483FAD787572B87864C634A358889B74E7E863BA5B5522D5266459617120`).
Release executable SHA-256:
`9DF818440E0A085C3D5C1D18B08243E9DDF483E4B9435CFEF5A2F2CF6CFC1CA4`.

Preserved stale-artifact failed logs:
`local-kbm/phase15-copyback-gated-runtime-bench-v1.log` (SHA-256
`D05DE6ED4C9E6EDE8A676D3F3CEDEA688A7961F1CA60261FF670B96977551B3B`),
`phase15-copyback-gated-runtime-bench-v2.log` (SHA-256
`4265A6D9E2C40BDEACD990F532BCE7AD366ABD5B74E9BF8751B45DC3B317F092`),
`phase15-copyback-gated-runtime-bench-v1-repeat.log` (SHA-256
`5B72A7E60122981909BB9FD058BA7F7D58B8C90442780DFF11D3DDB7B04ED119`),
`phase15-copyback-present-bench-v1.log` (SHA-256
`6EEF16876C863C355B5BC5421AC08B786BAF2F25E947F690DD0228D292C27C98`),
`phase15-copyback-present-bench-v2.log` (SHA-256
`E3EEF997D6B3AE37EC0812993226019A9E65CAC12AA1F2171CC354ECC156D724`), and
`phase15-copyback-present-bench-v1-repeat.log` (SHA-256
`AA8708E6308EB3D58BA77F4FE336C5CFC65DD45B2156D8BA2BF3203B8B23E373`).

Validation was performed at parent commit `d23f3d9` with the checkpoint source
and documentation files modified in the working tree; no push, deploy, settings
change, readiness touch, or game launch occurred. Environment: Windows 11 Home
`10.0.26200`; Intel i5-12400F with 12 logical processors; NVIDIA GeForce RTX
3060 driver `32.0.16.2101` dated `2026-10-19`. Build configuration: Cargo release
profile reported as `optimized + debuginfo`. Scenario: 32 native frame-loop
iterations, one registry-owned real D3D12 copy frame per iteration, and either
no swap chain or one hidden 1440 × 1440 two-buffer flip-discard swap chain with
one clear/present per native frame. Physical cores, system RAM, FG capability,
actual displayed frames, GPU idle time, display refresh, and allocation stacks
are unavailable; ownership is source-traced to the registry, provider, probe,
frame loop, swap chain, and COM handles.

Across the 4 corrected runtime successes:

- Measured CPU-visible readback wall range was `0.003–0.066 ms`; the derived
  `copy_back_ms` gate value was `1 ms` in `4/4` after ceiling conversion.
  Classification: measured interval and derived integer gate field; not GPU
  copy duration or gameplay copy-back.
- Native previous-frame-wall p50 was `2.148–2.767 ms`, p95 `2.674–3.997 ms`,
  p99 `2.794–5.625 ms`, and max `2.797–5.989 ms`; direct frame wall range was
  `1.153–5.989 ms`. Classification: measured standalone probe timing.
- Gate observation had `9/13` usable fields and `4` unavailable fields in every
  run: `gpu_idle_ms`, `displayed_fps`, `refresh_ms`, and `unbounded_growth`.
  Counters were `0` evaluated samples, `33` unavailable results, `1` incomplete
  observation, and `0` failures. No gate sample or pass was produced.
  Classification: measured fail-closed contract.
- Process-scoped dedicated delta was `0` and shared delta `+2,129,920` bytes
  while device, queues, and resources stayed live. Classification: derived
  deltas; no release-to-baseline claim.

Across the 4 corrected present successes:

- Measured CPU-visible readback wall range was `0.003–0.122 ms`; the derived
  `copy_back_ms` gate value was `1 ms` in `4/4`. Classification: measured
  interval and derived gate field, not displayed or gameplay timing.
- The display boundary produced `32` native intents, `32` policy-only proxy
  intents, `0` rejected frames, `0` fence mismatches, and `0` proxy submissions;
  `32` standalone `Present` calls succeeded. Classification: measured contract
  and DXGI calls, not generated FG frames or displayed frames.
- Native previous-frame-wall p50 was `33.326–33.331 ms`, p95 `33.356–33.377 ms`,
  p99 `33.360–33.455 ms`, and max `33.360–33.495 ms`; direct frame wall range
  was `8.319–33.591 ms`; single-present wall range was `5.725–30.537 ms`.
  Classification: measured standalone `std::Instant`, not gameplay pacing,
  stutter, displayed FPS, or FG timing.
- Gate observation had `9/13` usable fields and the same four unavailable
  fields, with `0` evaluations, `33` unavailable results, `1` incomplete
  observation, and `0` failures in every run. No sample or pass was produced.
  Classification: measured fail-closed contract.
- Process-scoped dedicated delta was `+35,651,584` bytes and shared delta
  `+4,202,496` bytes while queues, resources, swap chain, and command objects
  remained live. Classification: derived deltas; no release-to-baseline, leak,
  gameplay VRAM, or game-asset claim.
- Resource sample after probing: C free `20.72 GB`, D free `684.01 GB`, free
  physical RAM `6.99 GB`, visible RAM `15.85 GB` — measured.

This checkpoint makes one additional gate field traceably usable while keeping
the observation incomplete. It does not provide a complete gate sample, game
frame source, Streamline/FSR proxy, gameplay FPS, VRAM, stutter, displayed FPS,
GPU idle, or refresh measurement.

## Checkpoint 27 — derived refresh overhead from standalone present

### Implemented

- The hidden-window runtime probe derives `refresh_ms` from the ceiling of the
  worst measured `IDXGISwapChain::Present(1, …)` CPU wall after the graphics
  fence completes. The source label is
  `dxgi-present-wall-after-gpu-fence-ceil` and the field remains `Derived`.
- This value is refresh overhead from the standalone present call. It is not a
  monitor refresh period, actual displayed-frame timing, displayed FPS, FG
  timing, gameplay pacing, or a passing gate result.
- The runtime-only probe has no swap chain and keeps `refresh_ms` explicitly
  unavailable. Its observation remains `9/13` usable.
- The present probe now has `10/13` usable fields. `gpu_idle_ms`,
  `displayed_fps`, and `unbounded_growth` remain unavailable; no gate sample,
  pass, gameplay FPS, VRAM, stutter, or displayed-FPS result is produced.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 125 passed, 0 failed
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo build --release -p victory-reborn` — exit code `0`, performed before
  any hardware run in this checkpoint.
- `victory-reborn.exe --hw-runtime` — 4 successes, 0 failures.
- `victory-reborn.exe --hw-runtime-present` — 4 successes, 0 failures.

### Measured refresh-overhead and gate evidence

Build log: `local-kbm/phase16-refresh-release-build-v1.log`, SHA-256
`90E2402846629CDF0B6002BC0D6C17038BA00B9EC790D39B0F914D9D811B1127`.
Fmt log: `local-kbm/phase16-refresh-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase16-refresh-clippy-v1.log`, SHA-256
`2482BE61CB464179139EE2DB763FEEFBAC7627FCE56BB52300A765ADA063A1F3`.
Validation log: `local-kbm/phase16-refresh-validation-v1.log`, SHA-256
`35721BBD2E47DDA53BADC01F7B66E41F37EBCE36C906DE9E494A8538D29C73C2`.
Stress log: `local-kbm/phase16-refresh-concurrent-stress-v1.log`, SHA-256
`7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`.
Runtime logs: `local-kbm/phase16-refresh-runtime-v1.log` (SHA-256
`EA6A361E504A2341D7AC8AA72358BD123FC3188048866D87C98ABA523C20B63B`),
`phase16-refresh-runtime-v2.log` (SHA-256
`97B5F39066C28F09FBB234CBE1C006B427B97F739386F3BC4C23347FFF02A420`), and
`phase16-refresh-runtime-v1-repeat.log` (SHA-256
`1489434D08EA23197E322A822C21E9ACB95E9A13FBC4D225FD9C74D9A0F0157C`).
Present logs: `local-kbm/phase16-refresh-present-v1.log` (SHA-256
`25BF79CF6CD0D5B71747EF1853745E40AD6797D0C70902C181BB7486B5C1619C`),
`phase16-refresh-present-v2.log` (SHA-256
`0F801ED16B80A825F7A5DF085B579D2F2A461CADAE41AE96097EC4C43F0CDC97`), and
`phase16-refresh-present-v1-repeat.log` (SHA-256
`97511BFBDC67FF45E4EE522EFF92087F5B4EF133D651D4F8A396689525E6A955`).
Release executable SHA-256:
`97051DE89E4419FC8B588F5B49DF0592E469328E18FFB1A5AB683B3DB2B01400`.

Validation was performed at parent commit `556b78c` with the checkpoint source
and documentation files modified in the working tree; no push, deploy, settings
change, readiness touch, or game launch occurred. Environment: Windows 11 Home
`10.0.26200`; Intel i5-12400F with 12 logical processors; NVIDIA GeForce RTX
3060 driver `32.0.16.2101` dated `2026-10-19`. Build configuration: Cargo release
profile reported as `optimized + debuginfo`. Scenario: 32 native frame-loop
iterations with one registry-owned real D3D12 copy frame each; the present probe
adds one hidden 1440 × 1440 two-buffer flip-discard swap chain with one
clear/present per native frame. Physical cores, system RAM, FG capability,
actual displayed frames, GPU idle, monitor period, and allocation stacks are
unavailable; ownership is source-traced to the registry, provider, probe, frame
loop, swap chain, and COM handles.

Across the 4 runtime successes:

- The observation remained `9/13` usable with four unavailable fields:
  `gpu_idle_ms`, `displayed_fps`, `refresh_ms`, and `unbounded_growth`.
  Counters were `0` evaluations, `33` unavailable results, `1` incomplete
  observation, and `0` failures. No sample or pass was produced.
  Classification: measured fail-closed contract.
- Measured CPU-visible readback wall was `0.003–0.037 ms`; derived
  `copy_back_ms` was `1 ms` in `4/4`. Classification: measured interval and
  derived ceiling.
- Native previous-frame-wall p50 was `2.242–2.358 ms`, p95 `2.661–2.809 ms`,
  p99 `2.677–4.343 ms`, and max `2.683–5.039 ms`; direct frame wall range was
  `0.998–3.348 ms`. Classification: measured standalone probe timing.
- Process-scoped dedicated delta was `0` and shared delta `+2,129,920` bytes.
  Classification: derived deltas, not OS release.

Across the 4 present successes:

- Measured DXGI `Present` CPU wall was `6.044–30.447 ms`. The derived
  `refresh_ms` gate value was `30–31 ms`. Classification: measured call wall and
  derived ceiling; not monitor period, displayed frame timing, displayed FPS,
  FG timing, or gameplay pacing.
- The derived `30–31 ms` value exceeds both the recorded milestone threshold
  (`20 ms`) and final threshold (`5 ms`) for refresh overhead, but the pure gate
  produced no failures because the observation is still incomplete.
  Classification: derived policy comparison against documented thresholds; no
  verdict and no pass.
- The observation became `10/13` usable with three unavailable fields:
  `gpu_idle_ms`, `displayed_fps`, and `unbounded_growth`. Counters were `0`
  evaluations, `33` unavailable results, `1` incomplete observation, and `0`
  failures. No sample or pass was produced. Classification: measured
  fail-closed contract.
- Display boundary counters remained `32` native intents, `32` proxy intents,
  `0` rejected frames, `0` fence mismatches, `0` proxy submissions, and `32`
  standalone `Present` calls. Classification: measured contract and DXGI calls.
- Native previous-frame-wall p50 was `33.325–33.329 ms`, p95 `33.347–33.384 ms`,
  p99 `33.348–33.617 ms`, and max `33.349–33.735 ms`; direct frame wall was
  `8.944–33.735 ms`. Classification: measured standalone probe timing.
- Process-scoped dedicated delta was `+35,651,584` bytes and shared delta
  `+4,202,496` bytes while resources remained live. Classification: derived
  deltas; no release-to-baseline, leak, gameplay VRAM, or game-asset claim.
- Resource sample after probing: C free `20.72 GB`, D free `684.01 GB`, free
  physical RAM `6.88 GB`, visible RAM `15.85 GB` — measured.

This checkpoint makes refresh overhead traceably usable in the present probe
while keeping the observation short of a verdict. It does not provide a complete
gate sample, game frame source, Streamline/FSR proxy, gameplay FPS, VRAM,
stutter, displayed FPS, GPU idle, or game-asset growth conclusion.

## Checkpoint 28 — derived growth observation from live ledger samples

### Implemented

- Both hardware probes sample the registry ledger after every reclaimed frame.
  Each sample records live committed, occupied, and authoritative bytes; the
  cumulative `reclaimed` column and process-scoped DXGI usage are deliberately
  excluded from the growth decision.
- `unbounded_growth` is derived as observed when any per-frame live ledger value
  is non-zero or increases across adjacent samples. All corrected runs sampled
  `32` frames with maxima of `0` live committed, `0` live occupied, and `0`
  authoritative bytes, so the derived field was `false`.
- This is a bounded in-probe observation of registry-owned live state. It is not
  a proof about long-term game VRAM, driver-managed memory, allocation churn,
  OS commit, or cumulative reclaimed volume.
- The runtime-only probe is now `10/13` usable with `gpu_idle_ms`,
  `displayed_fps`, and `refresh_ms` unavailable. The present probe is `11/13`
  usable with only `gpu_idle_ms` and `displayed_fps` unavailable. No gate
  sample, pass, gameplay FPS, VRAM, stutter, or displayed-FPS result is produced.

### Validation performed

- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — 125 passed, 0 failed
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
- `cargo test --workspace --quiet concurrent` — 10 repeated runs, 4 concurrent
  tests per run, 0 failures.
- `cargo build --release -p victory-reborn` — exit code `0`, before all hardware
  runs.
- `victory-reborn.exe --hw-runtime` — 4 successes, 0 failures.
- `victory-reborn.exe --hw-runtime-present` — 4 successes, 0 failures.

### Measured growth-window and gate evidence

Build log: `local-kbm/phase17-growth-release-build-v1.log`, SHA-256
`E7A565C0FBCBD2613DF36FCA7570CC138DB10851FD76078C4C0452D07FFD9758`.
Fmt log: `local-kbm/phase17-growth-fmt-v1.log`, SHA-256
`DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`.
Clippy log: `local-kbm/phase17-growth-clippy-v1.log`, SHA-256
`2482BE61CB464179139EE2DB763FEEFBAC7627FCE56BB52300A765ADA063A1F3`.
Validation log: `local-kbm/phase17-growth-validation-v1.log`, SHA-256
`7090B27011CE281B87ED76DB232BB34FB559B970AA77E827111E9E10DC203FFE`.
Stress log: `local-kbm/phase17-growth-concurrent-stress-v1.log`, SHA-256
`7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`.
Runtime logs: `local-kbm/phase17-growth-runtime-v1.log` (SHA-256
`05E3F7909E6560AF5FC5CCAF094ABCEC0CA80B2C2D93715D42B5E849696C0D85`),
`phase17-growth-runtime-v2.log` (SHA-256
`B841C7492AD7D2D4E651552D3FA053D38A69CE530E8BD947B79728404168686D`), and
`phase17-growth-runtime-v1-repeat.log` (SHA-256
`E9B4DE5E22CE0EDF487573EC36EF3C08D54E9AF18A9838ABE37EDEB7ADF81382`).
Present logs: `local-kbm/phase17-growth-present-v1.log` (SHA-256
`34A3FCF7FCBEAC0372721677BB54FB61FCEA141F76429F0B5220DCBA5EF1B737`),
`phase17-growth-present-v2.log` (SHA-256
`B45B438B5F6166254D923DA8CA7704EE244267C17F37411A51E5432C8A6228F7`), and
`phase17-growth-present-v1-repeat.log` (SHA-256
`3931D4FB0E68B0ED910D7A42CFC4605ADF4E65F5BE760ECC489F9320A70DB737`).
Release executable SHA-256:
`243CB5555B02E9433924F42EE690CE273F9AE6FC4546CDAEDECE5111CE14D352`.

Validation was performed at parent commit `034c92b` with the checkpoint source
and documentation files modified in the working tree; no push, deploy, settings
change, readiness touch, or game launch occurred. Environment: Windows 11 Home
`10.0.26200`; Intel i5-12400F with 12 logical processors; NVIDIA GeForce RTX
3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release profile reported as
`optimized + debuginfo`. Scenario: 32 native frame-loop iterations with one
registry-owned real D3D12 copy frame each; the present probe adds one hidden
1440 × 1440 two-buffer flip-discard swap chain with one clear/present per frame.
Physical cores, system RAM, FG capability, actual displayed frames, GPU idle,
monitor period, allocation stacks, and long-term growth are unavailable;
ownership is source-traced to the registry, provider, probe, frame loop, swap
chain, and COM handles.

Across all 8 corrected successes:

- The growth window had `32` samples in every run with maximum live committed,
  occupied, and authoritative bytes all `0`. Derived `unbounded_growth` was
  `false` in `8/8`. Classification: measured live ledger maxima and derived
  in-probe observation; not OS, driver, gameplay VRAM, churn, or long-term proof.
- Mapped-readback wall was `0.003–0.578 ms` and derived `copy_back_ms` was `1 ms`
  in `8/8`. Classification: measured interval and derived ceiling.
- Runtime-only observations had `10/13` usable fields and missing
  `gpu_idle_ms`, `displayed_fps`, and `refresh_ms`. Present observations had
  `11/13` usable fields and missing `gpu_idle_ms` and `displayed_fps`. Counters
  in every run were `0` evaluations, `33` unavailable results, `1` incomplete
  observation, and `0` failures; no sample or pass was produced.
  Classification: measured fail-closed contract.
- Present-probe derived `refresh_ms` remained `30–31 ms`, above the recorded
  milestone and final thresholds. No verdict was produced because the
  observation is still incomplete. Classification: derived threshold concern.
- Runtime native previous-frame-wall p50 was `2.273–2.408 ms` in the four
  runtime successes; present-probe p50 was `33.320–33.332 ms`. Process-scoped
  deltas were dedicated `0` / shared `+2,129,920` bytes in runtime-only runs and
  dedicated `+35,651,584` / shared `+4,202,496` bytes in present runs.
  Classification: measured probe timing and derived deltas, not gameplay.
- Resource sample after probing: C free `20.72 GB`, D free `684.01 GB`, free
  physical RAM `6.84 GB`, visible RAM `15.85 GB` — measured.

This checkpoint reduces the unavailable gate fields to GPU idle and displayed
FPS. It still has no complete gate sample, game frame source, Streamline/FSR
proxy, gameplay FPS, VRAM, stutter, displayed FPS, GPU idle timing, or long-term
growth proof.

## Checkpoint 29 — reviewed DXGI statistics boundary (local only)

Resumed from CP28 `386c11539e8f00e8aec7ca32b809701c074d648d` on
`rebuild-from-scratch` in `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`.
The three pre-existing modified Reborn files were reviewed before further
changes. Original patch, inventory, baseline executable and raw probe logs are
preserved under `D:\VIctory-Reborn-evidence\2026-11-30-cp28-review`.

The existing changes passed 125 workspace tests, fmt and clippy before edits.
Their release baseline ran `--hw-runtime` and `--hw-runtime-present`
successfully. Review corrected the PresentCount commentary: DXGI reports the
last presented image/present identity, not merely successful Present calls;
skipped IDs prevent treating its delta as a distinct displayed-image count.
PresentRefreshCount remains a vblank ordinal. Reserved SyncGPUTime is explicitly
labelled as reserved, not GPU timing.

DXGI failures are retained and printed instead of discarded through `.ok()`.
A rate cannot bridge a missing/disjoint sample. Any reported ID rate is labelled
as an observer-wall ID rate, never displayed FPS. Displayed/FG and gameplay gate
fields remain unavailable under the existing proxy contract.

After correction: 125 tests passed; fmt, clippy (`-D warnings`) and whitespace
checks passed. A new isolated release build was created without overwriting any
existing executable. SHA-256:
`C101BCEFBBCBD820CBC97D0F5BF7895AC19B383A4BF3C6F20B75FFB0554BA13A`.
Raw hardware evidence: `D:\VIctory-Reborn-evidence\2026-11-30-cp29\present-1.log`
(SHA-256 `199B2394BD61E9A8C2C261DA2063C262D628F7279C0BE371C25429F03BDAFC9F`)
and `present-2.log` (SHA-256
`E23A221E52B3F2232B1E5BF1D1C091ADCF92F5876E445E33D5729F14654A491A`).
Both runs had 31 successful statistics samples and 1 disjoint/error sample;
0 gate evaluations, 33 unavailable results, 1 incomplete observation, 0 failures.
Classification: measured API outcomes/counters; no sample or pass produced.

Environment: Windows 11 Home 10.0.26200, i5-12400F (6 physical/12 logical),
16,617,616 KiB visible RAM, RTX 3060, driver 32.0.16.2101. Release profile is
optimized + debuginfo. Scenario: 32 registry-owned native probe iterations and
32 hidden 1440x1440 clear/presents. Source at measurement: CP28 plus the three
reviewed source files; documentation appended afterwards. Settings/cache/game
assets are not read or modified; allocation stacks are unavailable, ownership
is source-traced. No game, deploy, push, rollback replacement or legacy change.

GPU idle and displayed FPS remain missing. Standalone queue timing and display
observation may be collected next, but cannot silently redefine device-wide
idle or the existing game/FG-proxy gate. Confidence: high for source semantics
and recorded API outcomes; no confidence claim about gameplay performance.

## Checkpoint 30 — queue timestamp instrumentation and pure runtime observers

Continues CP29 `45bc516fb2e41ad8d6946e634574df1f15812e9d` locally on
`rebuild-from-scratch`, verified in the specified Reborn working directory.
Added real query/readback instrumentation to the existing standalone graphics
session and bounded pure runtime timing/display collectors. Timestamp mapping
occurs after Present and after the existing producing fence; no new wait or
submission is added. Device loss is rejected before completion, and present
sessions cannot switch graphics queues before allocator reuse.

132 tests passed, fmt/clippy/whitespace passed. Three independent standalone
present runs and one runtime-only control succeeded. Present runs each captured
32 valid timestamp samples and 31 same-queue gaps; equality/fence/generation
checks passed 32/32. GPU-idle and game/FG displayed-FPS gates remain unavailable:
queue gaps and hidden display counters cannot satisfy those fields. This is a
validated instrumentation checkpoint, not completion of the remaining gate
measurements or Project 10GB. See [the complete CP30 machine/evidence report](CP30_MEASUREMENT_STATUS.md)
for source paths, lifetimes, raw logs, hashes, measured/derived values, confidence
and outstanding requirements. No push, game launch, deploy, legacy change or
existing-release-executable replacement occurred.

## Checkpoint 31 — integrated native renderer and streaming lifecycle

Verified `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`, branch
`rebuild-from-scratch`, HEAD `0f6644b459a438207962aaae2947eb950d5cd2e3`
before this local checkpoint. Added the actual `--render-scene` application:
registry-owned mesh backing, prediction-driven GPU uploads with full byte
verification, shared immutable asset views, native HLSL/pipeline/vertex binding,
drawing and pixel checks, native Present, and producing-fence FrameLoop
settlement. This is runtime functionality, not another clear-only telemetry
probe. Native HLSL is not Xbox shader translation, and FG remains unattached.

Added GPU read fences preserving authority, blocking in-flight view withdrawal,
prediction expiry and resource-generation reset. One reusable pipeline,
allocator/list and bounded transfer buffers replace per-frame setup. First
unavailable timing is excluded, and all unavailable gate fields remain absent.

140 tests and fmt/clippy/whitespace passed. Four final-release runs verified
5,700 rendered frames, including two equivalent 900-frame grid128 runs, a
900-frame grid256 run, and 3,000 frames over 99.980 seconds. The latter kept
registry-owned geometry at a 9 MiB peak while performing 63 uploads, 63 asset
view bindings and 60 checked reclaims. Those are generated-scene ledger
observations, not total RAM/VRAM or Project 10GB proof. A separate 24-cycle
2 MiB CPU-provider test validates general byte-equality sharing/reclamation;
GPU content deduplication stays fail-closed without its proof.

See [CP31 renderer status](CP31_RENDERER_STATUS.md) and the
[machine/evidence report](../../memory-investigation/reborn-integrated-scene-cp31.md)
for exact scope, resource owners, hashes, measured/derived samples and limits.
Final probe SHA-256:
`6CDEF7F8F41A7668D374D6547235579ADAF4BCC11D3BEF3BE7EFB6D6DC628534`.
Raw evidence remains under
`D:\VIctory-Reborn-evidence\2026-11-30-integrated-scene\validated`.
No game launch, push, deploy, executable replacement or legacy backend change.

## Checkpoint 32 — sampled textures, progressive mips and shared materials

Verified repository `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`, branch
`rebuild-from-scratch`, parent CP31
`e08a05b9d7947bf97fb5c9f063b41bc5677da8e2`. Added atomic typed texture
declaration, actual default-heap RGBA8 backing, pitched per-mip uploads and
readback proof, live-owner mip readiness, safe shared-view retirement,
generation-checked SRVs/point sampling and material-tinted pixel verification.
Full-chain physical allocation is distinct from progressive mip initialization.

145 tests, fmt, strict clippy, whitespace and ten repeated concurrency runs
passed. Final release passed smoke, flat regression, 1,500 textured frames and
10,000 sustained textured frames (333.337 seconds). The long run verified
1,672 mip uploads and 10,000 center pixels, with 205 view withdrawals of each
asset type and 410 rejected stale handles. Peak/end logical registry backing
was 9,786,704 bytes. No gameplay memory or FPS result is inferred.

The explicit objective is sustained 30 FPS native in representative gameplay
alongside Project 10GB. Async transfers, broader scene/material support, genuine
title shader translation and game integration remain unfinished. Device-wide
idle, displayed/FG FPS and the final gate remain unavailable.

See [CP32 status](CP32_TEXTURE_STATUS.md) and the
[machine report](../../memory-investigation/reborn-textures-cp32.md).
Evidence is outside source in
`D:\VIctory-Reborn-evidence\2026-11-30-textures-cp32\candidate-1`.
No game, push, deploy, existing executable replacement or legacy modification.
