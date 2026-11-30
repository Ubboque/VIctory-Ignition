# Overnight development report — Victory Reborn

## Run identity

- Started: `2026-11-30T01:48:26Z` — measured from system clock.
- Branch: `rebuild-from-scratch` — measured from git.
- Starting commit: `6ea605619c33c06cd15a47c7293d16547bd8dbc9` — measured.
- Node: Windows 11 Home `10.0.26200`, i5-12400F, ~15.85 GB visible RAM,
  RTX 3060 12 GB driver `32.0.16.2101` — previously measured in this workspace.
- Authorization: local rebuild only. No push, deploy, exe replacement, game
  launch, readiness-marker edit, settings change, or cache deletion is performed.
- Evidence rule: every number is labelled measured, derived, estimated,
  inferred, or unavailable. Synthetic counters are never presented as hardware
  or gameplay results.

## Resource monitor

Measured at `2026-11-30T01:47Z`:

| Metric | Value | Classification |
|---|---:|---|
| C: free | `21.78 GB` | measured |
| D: free | `684.55 GB` | measured |
| Free physical RAM | `8.22 GB` | measured |
| Visible physical RAM | `15.85 GB` | measured |

No unbounded allocation is created by the synthetic workloads: the largest
Phase 1 in-process pool limit is `256 MiB`, and the adapter benchmark uses a
`64 MiB` limit with 16 resources. These are configured bounds, not measured OS
commit peaks.

## Completed commits in this rebuild line

Local-only, measured from `git log`:

1. `cec489b` — Phase 0 foundation and audited contracts.
2. `7cdb9b2` — pooled physical backing.
3. `87af336` — authority and fence-safe reclamation.
4. `28519c9` — synthetic Phase 1 benchmark and residency tracking.
5. `011a3d7` — generation-checked reclaim claims.
6. `6ea6056` — proven content-equal committed backing sharing.

Uncommitted work at report start: synthetic GPU adapter boundary and benchmark.

## Phase status

### Phase 1 — unified memory and physical backing

- **State:** synthetic foundation complete; real D3D12 backing not started.
- `materialise()` is the only commit entry point — implemented and tested.
- Demand commitment, CPU/GPU authority, dirty ranges, reusable heaps, and
  non-overlapping ledger columns — implemented and tested.
- Byte-for-byte identical backing sharing — implemented, fail-closed, and
  benchmarked. Achieved `71,303,168` bytes released in the synthetic workload.
  Classification: measured synthetic allocator-counter result.
- Synthetic GPU adapter boundary — implemented; 16 resources, descriptors,
  wait plans, fences, residency, and reclamation validated. Final committed,
  resident, descriptor, and heap-capacity counters are `0`. Classification:
  measured synthetic.

### Phase 2 — real D3D12 resource management

- **State:** blocked on adding a real device adapter without launching the game.
- Current `device.rs` contains traits only.
- No real D3D12 heap/resource/fence object has been created.
- No hardware D3D12 or DXGI measurement is claimed.

### Phase 3 — predictive streaming

- **State:** synthetic policy checkpoint complete; real texture I/O and device
  integration not started.
- `StreamPlanner` emits bounded prefetch and deload-candidate decisions with
  history cap, lookahead cap, speculative byte cap, and prediction claims.
- `SyntheticGpuAdapter` requires authoritative `local_used` before planning and
  routes deload candidates through registry claim/finalise with generation
  revalidation.
- Synthetic benchmark: 8 prefetch decisions and 4 fence-safe deloads;
  `262,144` logical bytes reclaimed, resident resources `12 → 8`.
  Classification: measured synthetic.
- Original-project heuristics were read as source facts (`zones.rs`,
  `texture/ahead.rs`, `feedback.rs`, `residency.rs`, `shadow.rs`) and used only
  as inferred design input. No original runtime behaviour was measured here.

### Phase 4 — bounded submission and fence-order settlement

- **State:** synthetic contract checkpoint complete; no D3D12 queue or device.
- `SubmissionQueue` allows one native frame at a time, bounds in-flight batches,
  items, and bytes, and publishes queue-tagged fences.
- Completion is head-of-flight only; later matching fences fail closed so
  deferred writes and retirement keep submission order.
- Displayed/FG frames are explicitly excluded from native submission frames.
- Synthetic benchmark: `64` native submissions, `64` completions, `0` rejections,
  peak in-flight `2`, wall time `0.027–0.041 ms` across 4 runs.
  Classification: measured synthetic, not device or gameplay timing.
- Original `host.rs`, `queue.rs`, `fence.rs`, `frame.rs`, `streamline.rs`, and
  launcher AutoTune sources were read as source facts and used only as inferred
  design input. No original runtime behaviour was measured here.

### Phase 5 — synthetic present timing and FG-input policy

- **State:** synthetic policy checkpoint complete; no DXGI, Streamline, or swap
  chain integration.
- `PresentPlanner` consumes only a fresh FG input matching the current native
  frame, bounded in submission order and tied to the producing fence.
- Stale inputs are discarded, absent inputs clear FG tags, and displayed frames
  are counted but never submitted or added to native frame statistics.
- Present timing fields are optional caller inputs; unavailable stays
  unavailable and is never replaced by a synthetic guess or policy threshold.
- Synthetic benchmark: `17` native presents, `16` FG presents, `33` displayed
  frames counted, `0` displayed frames submitted, `0` rejections, loop wall time
  `0.009–0.012 ms` across 4 runs. Classification: measured synthetic policy
  counters, not real present timing or FPS.
- Original `queue.rs`, `host.rs`, `streamline.rs`, and `frame.rs` behavior is
  source-derived inferred design input, not a runtime measurement.

### Phase 6 — four-mode AutoTune policy

- **State:** synthetic policy checkpoint complete; no settings applied.
- All four modes are emitted explicitly with source-derived console profile,
  render/display width, upscale quality, native cap `30`, displayed cap `60`,
  and frame multiplier `2`.
- Framegen capability selects `auto` or `fsr` without changing the native cap.
- Recommendation for the declared primary target is `performance`, driven by
  source-derived small-host rules. Classification: inferred design input.
- Synthetic benchmark emits `4` plans, `0` settings changes, planning wall time
  `0.018–0.021 ms` across 4 runs. Classification: measured synthetic CPU loop;
  plan values are source-derived policy, not FPS or memory measurements.

### Phase 7 — bounded synthetic frame-loop dispatcher

- **State:** synthetic contract checkpoint complete; no device, swap chain, or
  game loop.
- `FrameLoop` orders AutoTune, preflight, native submission, FG publication,
  present, native-only frame stats, and explicit head-of-flight settlement.
- Oversized item lists or unavailable FG input slots are rejected before a
  submission frame opens; displayed frames never enter submission or native
  frame statistics.
- Gate evaluation is `Unavailable` unless a caller supplies measurements; no
  pass is synthesized from policy values.
- Synthetic benchmark: `16` native frames, `16` FG presents, `32` displayed
  frames counted, `0` displayed frames submitted, `16` settled fences,
  `0` rejections, loop wall time `0.007–0.009 ms` across `4` runs.
  Classification: measured synthetic counters, not hardware timing or FPS.

### Phase 8 — pure synthetic launcher/handoff model

- **State:** in-memory contract checkpoint complete; no process, settings, or
  readiness side effects.
- `LauncherModel` consumes an AutoTune plan, frame-loop counters, and a
  caller-supplied gate status. It emits `SyntheticReady` only when the plan,
  mode, gate, frame, and settlement checks all pass.
- A missing plan, unavailable gate, failed gate, absent frames, rejected frames,
  rejected settlements, or mode mismatch blocks in memory. `Unavailable` is the
  fail-closed default and is never converted into a pass.
- Synthetic benchmark: `1` unavailable-gate block and `1` synthetic-ready verdict
  from a caller-supplied gate sample, `process_started=false`,
  `settings_written=false`, `readiness_touched=false` across `4` runs.
  Classification: measured synthetic counters; caps are source-derived policy.

### Phase 9 — rendering and final gate

- **State:** standalone runtime, fail-closed labeled gate observation, a
  hidden-window native/display present boundary, a measured CPU readback wall
  for `copy_back_ms`, derived refresh overhead from a standalone `Present` call,
  and a derived live-ledger growth observation are complete; real game rendering
  path and complete measured gate sample remain absent.
- `FrameLoop`, `SubmissionQueue`, present policy, hardware-informed AutoTune,
  registry-owned real D3D12 frames, measured standalone previous-frame wall
  input, measured mapped-readback wall, per-frame live ledger samples, and
  fail-closed gate sampling now run in one opt-in probe.
- A labeled observation carries all 13 final-gate fields with evidence classes.
  An incomplete observation produces no `GateSample` and no pass; only
  `Measured` or `Derived` fields with values can be evaluated.
- `copy_back_ms` is derived from the ceiling of a readback wall measured after
  the producing queue's fence completes. It is CPU-visible map/compare/unmap
  timing, not GPU copy duration, gameplay copy-back, or displayed timing.
- `refresh_ms` means refresh overhead, not monitor period. In the present probe
  it is derived from the ceiling of the measured DXGI `Present` CPU wall after
  the graphics fence completes; it stays unavailable without a swap chain.
- `unbounded_growth` is derived from measured live committed, occupied, and
  authoritative registry-ledger samples after each reclaimed frame. Cumulative
  reclaimed bytes and process-scoped DXGI usage are excluded; a false result is
  only a bounded in-probe observation.
- A policy-only FG proxy boundary converts each native present plan into one
  native intent and bounded proxy intents. Proxy intents reuse the native fence
  and never submit, signal, or enter native frame statistics.
- A real hidden DXGI swap chain now receives one standalone `Present` call per
  native frame, but no Streamline/FSR proxy exists. Present calls and FG policy
  counts are not displayed-frame or gameplay measurements.
- Native 30 FPS / displayed 60 FPS and Project 10GB remain targets, not
  achievements. No gameplay FPS, stutter, VRAM, or displayed-FPS measurement is
  claimed.

### Phase 10 — real D3D12 boundary

- **State:** Checkpoints 14–28 complete; standalone runtime, fail-closed gate
  observation, real hidden-window present boundary, labeled readback-wall
  derivation, derived standalone refresh overhead, and live-ledger growth
  observation exist, but the game runtime remains unconnected.
- A standalone opt-in probe creates a real `ID3D12Device` on the RTX 3060 and
  reads DXGI adapter capacities, identity, LUID, node count, and creation wall
  time.
- A second opt-in probe queries process-scoped DXGI current usage, budget, and
  reservation for dedicated and shared segments. These values are process
  accounting, not total GPU usage, allocation attribution, or gameplay VRAM.
- A third opt-in probe creates a real default heap and four placed buffers.
  Dedicated usage increases by the derived heap size and returns to baseline
  after release. Heap placement is backing sharing, not content deduplication.
- A fourth opt-in probe puts real D3D12 backing under `UnifiedRegistry`
  authority. Four committed heaps/resources are reclaimed through the
  generation-checked claim/finalize path, with no queue, fence, or upload.
- A fifth opt-in probe creates real graphics/compute/copy command queues with
  one fence per queue. A graphics signal does not advance the other fences, and
  all three local signals complete. No command list is submitted.
- A sixth opt-in probe submits one real copy command list that uploads a
  deterministic 64 KiB pattern and verifies all bytes through readback after a
  queue-local fence. No game asset, shader, texture, swap chain, or frame timing
  is involved.
- A seventh opt-in probe creates a hidden window and a real two-buffer
  flip-discard DXGI swap chain on a graphics queue, then captures and measures
  both back-buffer handles. It performs zero presents and submits zero command
  lists at creation.
- An eighth opt-in probe creates RTVs, clears the current back buffer through
  one direct command list per frame, waits only the graphics queue fence, and
  calls DXGI `Present` 30 times. The first attempt failed at allocator reset;
  the fix and the failed raw log are preserved. The successful workload reports
  standalone clear/present intervals, not gameplay FPS.
- A ninth opt-in probe commits a registry-owned real placed resource through
  `materialise()`, records two copy-queue fences through `submit_gpu_write()`,
  verifies 64 KiB of synthetic bytes via mapped readback, completes only that
  queue's fences, and reclaims through claim → wait → finalize with generation
  revalidation. Graphics and compute fences remain unchanged.
- A tenth opt-in probe drives `FrameLoop` and `SubmissionQueue` with 32 real
  registry-owned copy frames, hardware-informed AutoTune inputs, previous-frame
  measured wall time, policy-only present/FG counts, and fail-closed gate
  sampling. No swap chain, game frame source, FG proxy, or measured gate sample
  exists.
- An eleventh opt-in checkpoint adds a fully labeled 13-field gate observation.
  Eight fields are usable from probe evidence and five remain unavailable, so
  the observation produces no sample and no pass in `4/4` runs.
- A twelfth opt-in checkpoint connects each registry-owned copy frame to one
  hidden-window clear/present on a graphics queue. A policy-only display boundary
  emits native and proxy intents without submitting proxy work, the graphics
  fence stays isolated from the copy fence, and the gate still fails closed.
- A thirteenth opt-in checkpoint separates the CPU-visible mapped-readback wall
  from GPU/fence wait timing and derives `copy_back_ms` from its worst ceiling.
  The observation becomes `9/13` usable but still fails closed on four fields.
- A fourteenth opt-in checkpoint derives `refresh_ms` from the measured DXGI
  `Present` wall after the graphics fence completes. Only the present probe
  becomes `10/13` usable; the derived value exceeds recorded thresholds but no
  verdict is produced because the observation remains incomplete.
- A fifteenth opt-in checkpoint derives `unbounded_growth` from measured live
  registry-ledger samples after each reclaimed frame. The runtime probe becomes
  `10/13` usable and the present probe `11/13`; both still fail closed and no
  long-term or gameplay VRAM conclusion is made.
- Registry content equality without verified readback still fails closed; the
  standalone upload readback proves only its synthetic payload.
- No game authorship, shader/pipeline path, Streamline/FSR proxy, or game path
  exists.
- Real D3D12 work is confined to `victory-reborn-d3d12`; default tests and
  synthetic benchmarks still create no device.

## Validation log

At `6ea6056`, before adapter work:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `52 passed, 0 failed`.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`.
- `cargo run --release -p victory-reborn -- --bench-phase1` — recorded and
  repeated successfully. Raw evidence: `local-kbm/phase1-synthetic-bench-v2.log`
  and `phase1-synthetic-bench-v2-repeat.log`.

At `c50c67b`, after adapter checkpoint:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `56 passed, 0 failed`
  (`core` 10, `gpu` 9, `memory` 31, `runtime` 6, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-adapter` — 1 recorded run
  and 3 repeated runs, `0 failures`. Setup `0.041–0.052 ms`, reclaim
  `0.019–0.029 ms`. Classification: measured synthetic, not gameplay.
- Raw evidence: `local-kbm/phase1-adapter-bench-v1.log` (SHA-256
  `9F6823B3E85DF044BC3F7B7E80D8D19515A9D9D4EC7B125B2AF7B4EB6D1F7A87`) and
  `phase1-adapter-bench-v1-repeat.log` (SHA-256
  `EFE58F84A492C79D18D2A0A855BC1B9AE36331E5A018EE304278D41E6B8A3E66`).

At `d2baf27`, after streaming checkpoint:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `63 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 6, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-stream` — 1 recorded run
  and 3 repeated runs, `0 failures`. Prefetch plan `0.005–0.012 ms`, deload plan
  `0.002 ms`. Classification: measured synthetic, not gameplay.
- Raw evidence: `local-kbm/phase1-stream-bench-v1.log` (SHA-256
  `E278C5590E58C4830ACFE0FDC2BCB544FB6B41F5F491ADD00B8BED588B09D85F`) and
  `phase1-stream-bench-v1-repeat.log` (SHA-256
  `9A8D4A8A902F7852E9FFA6CB659E8F92928910A56AA3D0B6A20F96EEA92B7ED3`).

At `f52a729`, after submission checkpoint:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `69 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 12, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-submission` — 1 recorded run
  and 3 repeated runs, `0 failures`. Native submissions and completions `64`,
  rejections `0`, loop wall time `0.027–0.041 ms`. Classification: measured
  synthetic, not device or gameplay timing.
- Raw evidence: `local-kbm/phase4-submission-validation-v1.log` (SHA-256
  `1A1C3D94D63D4F62E5BC8F4837B51F901C9A12DEF0202AA635142867B3429112`),
  `phase4-submission-concurrent-stress-v1.log` (SHA-256
  `EA41AE1626B1AE3747C04C295CC5C5DA402D244129F2FEF37FCF7FF431070F1E`),
  `phase4-submission-bench-v1.log` (SHA-256
  `A5A2D1ADD3E90D1C803B27DCB534493845279D8FDC2FAAD975E449DBDE72EDFE`), and
  `phase4-submission-bench-v1-repeat.log` (SHA-256
  `270E3C317B274F29269FB0DF275892DFC6873415455155D7239B0E10670B0C9C`).

Present checkpoint validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `74 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 17, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-present` — 1 recorded run
  and 3 repeated runs, `0 failures`. `17` native presents, `16` FG presents,
  `33` displayed frames counted, `0` displayed frames submitted, loop wall time
  `0.009–0.012 ms`. Classification: measured synthetic policy counters; injected
  timing fields are not hardware present timing.
- Raw evidence: `local-kbm/phase5-present-validation-v1.log` (SHA-256
  `41C39B036B85679E0D2FA4B38EE7D274E5CFDD8040E690C18B5E17D97135A002`),
  `phase5-present-concurrent-stress-v1.log` (SHA-256
  `27DAFD4027908F827E53899496CFCDED7047B0EA37485522CC9458800412ED2C`),
  `phase5-present-bench-v1.log` (SHA-256
  `90016180A7C9DEAE5CEC0105AF06340883261C97090544313A0F96BEB565162D`), and
  `phase5-present-bench-v1-repeat.log` (SHA-256
  `AD971695E2C9CEB4ECB5BD988FBCC0ACE64AD08EABBEB84B1AF113FA9B93EA74`).

AutoTune checkpoint validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `80 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 23, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-autotune` — 1 recorded run
  and 3 repeated runs, `0 failures`. Four plans emitted, `0` settings changes,
  planning wall time `0.018–0.021 ms`. Classification: measured synthetic CPU
  loop; plan values are source-derived policy.
- Raw evidence: `local-kbm/phase6-autotune-validation-v1.log` (SHA-256
  `BD78811FF21F4B71BC674F8627E672B673BDBF19A92439786D92EEA7A491C247`),
  `phase6-autotune-concurrent-stress-v1.log` (SHA-256
  `36F37BEB625CDAE8D90B58DF18FA35CDAA4A5414EE72A96A1DFE482FF88A865C`),
  `phase6-autotune-bench-v1.log` (SHA-256
  `9D43CC82D30254EC5EADAF700612C352B071EFB668DF684AD0FDB225836E47C7`), and
  `phase6-autotune-bench-v1-repeat.log` (SHA-256
  `2DEF85F1BB48335CAF20685B39757F48BA60BC3CA000CA032D85961F12D8B984`).

Frame-loop checkpoint validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `88 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 31, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-frame-loop` — 1 recorded run
  and 3 repeated runs, `0 failures`. `16` native frames, `16` FG presents,
  `32` displayed frames counted, `0` displayed frames submitted, `16` settled
  fences, loop wall time `0.007–0.009 ms`. Classification: measured synthetic
  counters; injected frame samples are not hardware timing and gate is
  `Unavailable`.
- Raw evidence: `local-kbm/phase7-frame-loop-validation-v1.log` (SHA-256
  `0B4861A6A50209201F9932629005D7E1BEB0B165DF0252A355A13006BE403FDE`),
  `phase7-frame-loop-concurrent-stress-v1.log` (SHA-256
  `959B8BDFB3F661AD88B96923B541206F1866E428BB22890F2BB5DB16E0EF566F`),
  `phase7-frame-loop-bench-v1.log` (SHA-256
  `68BD001FC4F9E400CE8BBBD128F916DFC258BA2DC1A8A72BF6A2922B879BDEF1`), and
  `phase7-frame-loop-bench-v1-repeat.log` (SHA-256
  `53A711D64C1D6A05AD40FE42D9F83C6A265DB3FE49C1E43424F307502D088212`).

Launcher checkpoint validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `94 passed, 0 failed`
  (`core` 10, `gpu` 16, `memory` 31, `runtime` 37, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-launcher` — 1 recorded run
  and 3 repeated runs, `0 failures`. `1` unavailable-gate block, `1`
  synthetic-ready verdict from a caller-supplied gate sample,
  `process_started=false`, `settings_written=false`,
  `readiness_touched=false`. Classification: measured synthetic counters; the
  ready verdict is an in-memory policy result, not authorization to launch.
- Raw evidence: `local-kbm/phase8-launcher-validation-v1.log` (SHA-256
  `54B0A662AD80611B7440DC3DD9775617B8ADA5519AE2C40FE09DF79AE519BF77`),
  `phase8-launcher-concurrent-stress-v1.log` (SHA-256
  `F40FD3EB245D59439153477D6C368A166736A81D003FB344F38F9CC300E1256B`),
  `phase8-launcher-bench-v1.log` (SHA-256
  `0A38B7D1DB08556FF09890CE1BC40CBC122AC8903653BB7BB85F2A5FD8C45112`), and
  `phase8-launcher-bench-v1-repeat.log` (SHA-256
  `DAC47688CCE1823E20B22503B9616BD62DCD7F75658F1E25E0B59FBC1E535BDA`).

Run-identity checkpoint validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `98 passed, 0 failed`
  (`core` 14, `gpu` 16, `memory` 31, `runtime` 37, app 0). Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --bench-run-id` — 1 recorded run and
  3 repeated runs, `0 failures`. Empty identity: `8` missing fields; explicit
  identity: `8` unavailable fields, `0` measured fields,
  `fully_identified=false`. Classification: measured synthetic contract check.
- Raw evidence: `local-kbm/phase9-run-id-validation-v1.log` (SHA-256
  `CE5BC4C1390D37FF848ED731A495C8C81636FBC0BED2F56109BCD1EB542E4FF7`),
  `phase9-run-id-concurrent-stress-v1.log` (SHA-256
  `EE3F9BCA8722E1DDE98FE48A17627A4189C6C4A9B10EC4C2CF08F5DE8927DD6A`),
  `phase9-run-id-bench-v1.log` (SHA-256
  `C8737FC9705723A9F778AFDD9E50625B76574C6E70D76071FC5E71E66D4B896D`), and
  `phase9-run-id-bench-v1-repeat.log` (SHA-256
  `F26C8C1A943F31E6096D4897E345DE9BF6315885054D7638B4AAB8595250A33D`).

Hardware device probe validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `101 passed, 0 failed`
  (`core` 14, `d3d12` 3, `gpu` 16, `memory` 31, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-device` — 1 recorded run and
  3 repeated runs, `4` device creations, `0` failures. Adapter:
  `NVIDIA GeForce RTX 3060`, vendor `0x000010DE`, device `0x00002504`, LUID
  `00000000:0000CEAF`, node count `1`, accepted feature level `0x1200`.
  DXGI capacities: dedicated video `12,701,401,088` bytes, dedicated system
  `0`, shared system `8,508,219,392`. Device creation wall time `298.313`,
  `184.608`, `182.469`, `194.773 ms`. Classification: measured hardware probe;
  capacities are driver-reported capacities, not current VRAM usage, and wall
  time is not frame timing.
- Release executable SHA-256:
  `B8424D1E1FE733C0289792D602E1853AFE02C14F9DE0FC126FF882AA3CF52BF0`.
- Raw evidence: `local-kbm/phase10-hw-device-validation-v1.log` (SHA-256
  `C14105F2C1805E51796F5FAF9C75837780FC8D734311DAF472E83FD54EB74815`),
  `phase10-hw-device-concurrent-stress-v1.log` (SHA-256
  `1074A323C3EAE0926BC07E276919FB0319760672B0846E25DF5BACB2FFEFF6B5`),
  `phase10-hw-device-bench-v1.log` (SHA-256
  `F3CE09B4F7F0DBBDCDD56AD3E95CC9F8BF5784239C7C824A8979F0ECB6B70860`), and
  `phase10-hw-device-bench-v1-repeat.log` (SHA-256
  `48C0291E5D1DF1477EA88E86E84C59139614B26A0F331E59C4804FFD61891DFB`).

Current video-memory query validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `103 passed, 0 failed`
  (`core` 14, `d3d12` 5, `gpu` 16, `memory` 31, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-memory` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. Dedicated process usage
  `7,778,304` bytes, budget `11,896,094,720`, available for reservation
  `6,082,265,088`, current reservation `0`; shared process usage `7,938,048`,
  budget `7,814,372,967`, available for reservation `4,041,404,211`, current
  reservation `0`; query wall time `0.005–0.009 ms`. Classification: measured
  process-scoped DXGI accounting, not total GPU usage, gameplay VRAM, FPS, or
  stutter.
- Release executable SHA-256:
  `46604BBE5E781D3BC2F24F89B0F84C5BF62643E5D4096FDB1BD4562E38F5643D`.
- Raw evidence: `local-kbm/phase10-hw-memory-validation-v1.log` (SHA-256
  `31AEC6CFE3D9F8D6A56D46D40BFD763ECDE1C5AA7A7D2A1812A0A3AC33CD944A`),
  `phase10-hw-memory-concurrent-stress-v1.log` (SHA-256
  `257D1E830607E590662D70FA1418E5CD89EDE9922254B4889BECC29C1501FA35`),
  `phase10-hw-memory-bench-v1.log` (SHA-256
  `47B7E793A09C93360AD24972B911D545E129B36D870F6E587230003303715986`), and
  `phase10-hw-memory-bench-v1-repeat.log` (SHA-256
  `E86732752E4EA931B38E03E6A9B2B8CF75F336FCD274666E14540BB7CD81F6EE`).

Real heap-backed buffer validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `106 passed, 0 failed`
  (`core` 14, `d3d12` 8, `gpu` 16, `memory` 31, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-heap` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. Measured allocation size
  `1,048,576` bytes and alignment `65,536`; derived heap size `4,194,304`;
  four successful placed-resource calls in one heap. Dedicated process usage
  delta `+4,194,304` bytes after creation and `0` after release; shared delta
  `0` in all four runs. Heap creation `0.509–3.857 ms`, placement of four
  buffers `0.046–1.363 ms`. Classification: measured hardware API values and
  wall time; layout and deltas derived; not gameplay performance.
- Release executable SHA-256:
  `47276397E7C1E8C64AB117931A8DBD086882284B7505AB33F00EC582FDA90C79`.
- Raw evidence: `local-kbm/phase10-hw-heap-validation-v1.log` (SHA-256
  `C09F841CE3791710C5A88473EBC4A4C70F6BA8140FE76F559F3F0B13165BB7A1`),
  `phase10-hw-heap-concurrent-stress-v1.log` (SHA-256
  `619E6DA1E8819C99EF9ECB4355B21E68D526B770E0DDB27D5922110B41CABEC7`),
  `phase10-hw-heap-bench-v1.log` (SHA-256
  `5A5DB7CDB5479345ABA3B83BF2B6DE2D76040A267248C0B43AF5ED39D17610E3`), and
  `phase10-hw-heap-bench-v1-repeat.log` (SHA-256
  `3AE9CFCD7F31D2E1FBFC6294A4161EE2F777F155DF75D1D85325560751B98C69`).

Registry-backed real heap validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `108 passed, 0 failed`
  (`core` 14, `d3d12` 9, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-registry` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. Four registry commits created
  four real D3D12 resources and `4,194,304` tracked committed bytes. Dedicated
  process usage changed by `+4,194,304` bytes after commit and `0` after
  reclaim/release; shared delta was `0`. Four reclaim claims succeeded, the
  stale handle was rejected, and tracked committed bytes returned to `0`.
  Registry commit wall time `1.337–1.735 ms`. Classification: measured hardware
  state and wall time; deltas derived; not gameplay performance.
- Release executable SHA-256:
  `E01704FB9A92E4C75B2E6959258861B85CA9F45A8AE1B76BA2CA9A35561C82C2`.
- Raw evidence: `local-kbm/phase10-hw-registry-validation-v1.log` (SHA-256
  `9FB464AE8BFDFF8D8FC2D8E68C6A63071F079441C9FB644A1D77A8302994C231`),
  `phase10-hw-registry-concurrent-stress-v1.log` (SHA-256
  `C0C620B9771197EEDAA030382F2D912E2540A73E75634EB8CB79F2B728222833`),
  `phase10-hw-registry-bench-v1.log` (SHA-256
  `95E78840AF94B8970102A7EA25AA5CFA3DD3313C220F6A970196608EC1118955`), and
  `phase10-hw-registry-bench-v1-repeat.log` (SHA-256
  `D1A73B9320507327EF83C4942414FB706680286505E886C7864132E78BB70C27`).

Real command-queue and fence validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `110 passed, 0 failed`
  (`core` 14, `d3d12` 11, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-queues` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. Three real command queues and
  three queue-local fences were created; queue type ordinals were `0`, `2`, `3`;
  graphics signal isolation held in `4/4`; all `3/3` local signals became ready
  in `4/4`. Full probe wall time `0.026–0.042 ms`; individual waits reported
  `0.000 ms` and are at or below timer granularity. Classification: measured
  hardware state and wall time, not gameplay frame timing.
- Release executable SHA-256:
  `FA2EE96493922C4ED6C0CB2835B6956DEA031455402FF348096BA278EA13B410`.
- Raw evidence: `local-kbm/phase10-hw-queues-validation-v1.log` (SHA-256
  `0A97C1232D1CEB80829831F42F98BD1CA5183D74A0FE0776B4559625C2ADC0CD`),
  `phase10-hw-queues-concurrent-stress-v1.log` (SHA-256
  `813680ABDE52699D452D0B0E6984E61B9163CD51897951B5C65DA9DFBE6705AF`),
  `phase10-hw-queues-bench-v1.log` (SHA-256
  `463B0DF69B65B386F02CCB32536E6C571AEA0CB1D23C8532B23CDE922DD42E94`), and
  `phase10-hw-queues-bench-v1-repeat.log` (SHA-256
  `7A784DED915DD4029FBDE8FB188B5CD58245D31F5A197A779FB15DFDFC1B1F64`).

Real upload and verified readback validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `111 passed, 0 failed`
  (`core` 14, `d3d12` 12, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-upload` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. One copy command list and one
  queue-local fence were submitted per run; all `65,536` synthetic payload bytes
  were verified through readback in `4/4`; observed fence value was `1` in `4/4`.
  Probe wall time was `1.847–9.056 ms`. Classification: measured hardware state
  and wall time, not gameplay frame timing.
- Process-scoped DXGI usage after probe-local upload resources were dropped but
  while the device/queue remained live had derived deltas of `+1,052,672`
  dedicated bytes and `+6,033,408` shared bytes in `4/4`. Classification:
  measured OS process accounting with derived deltas; no release-to-baseline,
  leak, gameplay VRAM, or game-asset claim is made.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to `upload_and_verify`.
- Release executable SHA-256:
  `2F08152CC894BFED6A3CDD4F7A7120902067508D676F17886D5D0C6BA42DDCC3`.
- Raw evidence: `local-kbm/phase10-hw-upload-validation-v1.log` (SHA-256
  `62990E649002E77E319E69610AA4277C0A8D13FF907BF44A5D8ACD96CF2904D7`),
  `phase10-hw-upload-concurrent-stress-v1.log` (SHA-256
  `CE42A5FC2D7AA58097FB337343AA7BC1D1E6BACD8661F5C093A04E6ADB635EFA`),
  `phase10-hw-upload-bench-v1.log` (SHA-256
  `771CEAA0A8D16A1FACB187D3C808008C37CBE38A683D1FD5BEB564C491427234`), and
  `phase10-hw-upload-bench-v1-repeat.log` (SHA-256
  `50A417C71ABA427B2DEC79DDF2ACD3112ECE7E56BF88A773640F417666209DC2`).

Real swap-chain validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `112 passed, 0 failed`
  (`core` 14, `d3d12` 13, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-swapchain` — 1 recorded run and
  3 repeated runs, `4` successes, `0` failures. A hidden two-buffer flip-discard
  chain was created in `4/4`; DXGI reported `64 × 64`, format ordinal `28`,
  buffer count `2`, swap-effect ordinal `4`; both back-buffer handles were
  obtained in `4/4`; current index was `0`. Zero presents, zero command-list
  submissions, and zero render target views were reported. Classification:
  measured hardware state, not rendering or frame timing.
- Process-scoped DXGI deltas while the swap chain was live were `+262,144`
  dedicated and `+1,048,576` shared bytes in `4/4`. After dropping the chain
  and probe-held references, the dedicated delta was `0` and the shared delta
  remained `+1,048,576` in `4/4`. Classification: measured stage values with
  derived deltas; no release-to-baseline claim because the queue, device, and
  window remained live.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to `SwapChainProbe` and `ProbeWindow`.
- Release executable SHA-256:
  `D9651CA318B1C937430487A139F3F456C71B4BCDEFE3C0EA9DDEF46B0A1DB445`.
- Raw evidence: `local-kbm/phase10-hw-swapchain-validation-v1.log` (SHA-256
  `E7155781DA13D5968F9506653198C9C7B789E58488C9106A393BA8B128CDEA1E`),
  `phase10-hw-swapchain-concurrent-stress-v1.log` (SHA-256
  `4848C2F20F9861CEA531209BA3A572364D9C44EB6A48322CA6273163D343F45D`),
  `phase10-hw-swapchain-bench-v1.log` (SHA-256
  `A96B347DE208C86CBB932F5452B50C8ECF183FCE1E548DE6F6A9CA63C36DFD63`), and
  `phase10-hw-swapchain-bench-v1-repeat.log` (SHA-256
  `F9EB6E4EC19D858A6EC492BB4B2F37D70EC2BD8C0C59E4740D060FA734019FF9`).

Real clear/present validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `114 passed, 0 failed`
  (`core` 14, `d3d12` 15, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-present` — one initial failure
  at `ResetCommandAllocator`, preserved as raw evidence, then `4/4` successes
  after explicitly closing the newly created command list before the first
  allocator reset.
- In `4/4` successes: `30` presented frames, `30` direct command lists, graphics
  fence `30` observed as `30`, two RTV-backed buffer handles, zero shaders, zero
  FG inputs, and zero Streamline/FSR attachments. Classification: measured
  standalone probe state.
- Frame interval mean `32.249–32.415 ms`, p95 `33.350–33.428 ms`, max
  `33.369–33.534 ms`; sequence rate `30.804–30.959 Hz` derived from whole-run
  wall time. Classification: measured probe intervals and derived rate; not
  gameplay FPS or stutter evidence.
- Process-scoped dedicated delta `+262,144` and shared delta `+3,121,152` to
  `+3,514,368` bytes while resources remained live. Classification: measured
  stage values with derived deltas; no release-to-baseline claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to the probe and COM handles.
- Release executable SHA-256:
  `DEECBE444FB0665AB4E304A6C73C6961A20EBC8EEC5E955A5B788423AC7BDA7C`.
- Raw evidence: `local-kbm/phase10-hw-present-validation-v1.log` (SHA-256
  `EE81B40B06166F05692411F47BCA912B68F4708A91923C1E11502E98AE3EA23F`),
  `phase10-hw-present-concurrent-stress-v2.log` (SHA-256
  `2D5BB1E2B991E4A03AA5EC39E4EF3128B23680D167C4AF927D2A25479700604F`),
  `phase10-hw-present-bench-v1-failed-initial-reset.log` (SHA-256
  `A0806435C4C6D52EB2F8551C55F4FA4A77F48C71E7FF59D990AC41A609A2F9E6`),
  `phase10-hw-present-bench-v2.log` (SHA-256
  `6DF8163DE6FE49AEAE6FAFF855F7E4B6DC97095BB993A0C684F1FA1C736BB39E`), and
  `phase10-hw-present-bench-v2-repeat.log` (SHA-256
  `43321FD711205FE93856CBE0C83CB76074F2E20D827BDA97803A94D2B21C5614`).

Registry-connected GPU validation:

- `cargo fmt --all` — clean.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace --all-targets` — `115 passed, 0 failed`
  (`core` 14, `d3d12` 16, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-registry-gpu` — `4/4`
  successes, `0 failures`. Classification: measured standalone hardware.
- In `4/4`: `65,536` synthetic bytes matched after mapped readback; registry
  fences went `0 → 2 → 0`; copy fence serials `1` and `2` were observed as their
  own values; graphics and compute fences stayed `0 → 0` while copy went
  `0 → 2`; one generation-checked claim finalized `65,536` bytes and stale
  direct reclaim was rejected.
- Probe wall times: commit `0.339–0.401 ms`, first submit `0.564–2.224 ms`,
  readback verify `0.178–0.216 ms`, reclaim `0.007–0.009 ms`, total
  `2.139–3.848 ms`. Classification: measured `std::Instant`, not frame timing.
- Process-scoped dedicated delta `0` and shared delta `+2,129,920` bytes while
  queues, buffers, and device remained live. Classification: derived deltas;
  no release-to-baseline claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to registry, provider, probe, and COM
  handles.
- Release executable SHA-256:
  `FD27B3D93D9565A4DADDFBD4423625396B018F936F315ED7F5F796126AFB9068`.
- Raw evidence: `local-kbm/phase11-hw-registry-gpu-clippy-v1.log` (SHA-256
  `976D5E2CA8CB62A41440CA17CDA11AE5EA854A67DEFCD7A88033208893E2758E`),
  `phase11-hw-registry-gpu-validation-v1.log` (SHA-256
  `42F33AEB14FA0F96E35D5432F1BABB6AA94B7E890E339BDBD45C1A5BB115FD6E`),
  `phase11-hw-registry-gpu-concurrent-stress-v1.log` (SHA-256
  `95F0AC5F75FA3A65C4C8A4FC8AD4C9F37B19E72A3682634163E8C4CD28E0EF05`),
  `phase11-hw-registry-gpu-bench-v1.log` (SHA-256
  `DD918FCF9D2ECF5CC7A04ED79A2DFBFF109013C661A380D5274B803DB09C7231`), and
  `phase11-hw-registry-gpu-bench-v1-repeat.log` (SHA-256
  `D9F3572D68F4C25A592658CB942B6C326BD148E751C0B06B3EC36A32461FE65C`).

Standalone runtime integration validation:

- Validation was performed at parent commit `541164f` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `116 passed, 0 failed`
  (`core` 14, `d3d12` 17, `gpu` 16, `memory` 32, `runtime` 37, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-runtime` — `4/4` successes,
  `0 failures`. Classification: measured standalone hardware runtime.
- In `4/4`: 32 native frames, 32 recorded native samples, 32 submitted and
  settled batches, `0` rejections, 32 mapped-readback byte equalities, 32
  observed queue-local fences, and 32 stale reclaim rejections.
- Native previous-frame-wall percentiles were p50 `2.150–2.379 ms`, p95
  `2.593–2.733 ms`, p99 `2.655–7.303 ms`, max `2.657–9.341 ms`; direct frame
  wall range was `1.119–2.822 ms`. Classification: measured standalone
  `std::Instant`, not gameplay frame pacing.
- Hardware-informed AutoTune produced `performance`, series-s, `1080 × 1440`,
  performance upscale, FSR policy, native cap `30`, and displayed target `60`.
  Classification: derived policy from measured logical-thread, adapter-name,
  and dedicated-capacity inputs.
- Present policy counted `64` displayed policy frames and `32` FG inputs from
  `32` native frames; actual displayed frames stayed unavailable with
  `streamline_fsr_attached=false`. Classification: derived policy counters.
- Gate sampling reported `0` evaluated samples, `32` unavailable results, and
  `0` failures per run. Classification: measured fail-closed contract; no pass
  was fabricated.
- Process-scoped dedicated delta `0` and shared delta `+2,129,920` bytes while
  queues, resources, and device remained live. Classification: derived deltas;
  no release-to-baseline claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to the registry, provider, probe,
  frame loop, and COM handles.
- Release executable SHA-256:
  `30D2A3DF126EBD3C21A3E7BC95B7563418BA2A3102172C80DF1B04BC8DD43B3B`.
- Raw evidence: `local-kbm/phase12-hw-runtime-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase12-hw-runtime-clippy-v1.log` (SHA-256
  `DA8D2C5D29EA280F0946F7EDDA212A2625126B812D51B8BE2C32F93A62BDC0A0`),
  `phase12-hw-runtime-validation-v1.log` (SHA-256
  `CE2A4955C65534EA181F8CFCCA81B0B6E774BAC4A08B5D2F86E95550CE23C3DC`),
  `phase12-hw-runtime-concurrent-stress-v1.log` (SHA-256
  `3ACDD32A2A55C22ABB10301C83B93A8D4BDC1A8A985EF6BD5747D12124943B9F`),
  `phase12-hw-runtime-bench-v1.log` (SHA-256
  `B935842B58322349BDE5718554156E4D6C9E1ECB0C31A2D2F7249BD5FCA9AAEF`), and
  `phase12-hw-runtime-bench-v1-repeat.log` (SHA-256
  `95BF63DFCC7190386B9FFEA3502A47B82E7207B7FD8CBAC9E499D19BECF0E07A`).

Fail-closed gate observation validation:

- Validation was performed at parent commit `b09276c` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `119 passed, 0 failed`
  (`core` 14, `d3d12` 17, `gpu` 16, `memory` 32, `runtime` 40, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo run --release -p victory-reborn -- --hw-runtime` — `4/4` successes,
  `0 failures`. Classification: measured standalone hardware runtime.
- In `4/4`: the labeled observation had `8/13` usable fields and five
  unavailable fields (`gpu_idle_ms`, `displayed_fps`, `copy_back_ms`,
  `refresh_ms`, `unbounded_growth`); complete was `false`, no sample was
  produced, and no pass was reported.
- Frame-loop gate counters were `0` evaluations, `33` unavailable results,
  `1` incomplete observation, and `0` failures per run. Classification: measured
  fail-closed contract.
- Usable fields were registry committed `0` bytes (measured), process-scoped
  shared GPU `15,036,416` bytes (measured), CPU prepare `1 ms` (derived),
  native FPS `395–424` (derived), p99 `3–5 ms`, p999 `3–6 ms`, freezes `0`
  (derived), and corruption `false` (measured from mapped readback). Classification:
  standalone probe fields, not gameplay gate measurements.
- Native probe p50 was `2.320–2.485 ms`, p95 `2.802–3.121 ms`,
  p99 `2.941–4.948 ms`, max `2.960–5.745 ms`; frame wall range was
  `1.168–3.176 ms`. Classification: measured standalone `std::Instant`, not
  gameplay frame pacing.
- Process-scoped dedicated delta `0` and shared delta `+2,129,920` bytes while
  queues, resources, and device remained live. Classification: derived deltas;
  no release-to-baseline claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Allocation stack capture is
  unavailable; ownership is source-traced to the registry, provider, probe,
  frame loop, and COM handles.
- Release executable SHA-256:
  `385B29B74E94CB37723C84CB7F0EAACF1567179DA9472B41A468A459F313D59F`.
- Raw evidence: `local-kbm/phase13-gated-runtime-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase13-gated-runtime-clippy-v1.log` (SHA-256
  `DA8D2C5D29EA280F0946F7EDDA212A2625126B812D51B8BE2C32F93A62BDC0A0`),
  `phase13-gated-runtime-validation-v1.log` (SHA-256
  `C52CA0D9990E86E46A6232774713C7AB95F83742125691796317F648D035FBFF`),
  `phase13-gated-runtime-concurrent-stress-v1.log` (SHA-256
  `C31B486CC211F4D1146DB06616F42846E52FBD4127830118F047F621B0B3CDAE`),
  `phase13-gated-runtime-bench-v1.log` (SHA-256
  `476E883C6FFC499B14117798E525802C32C2E7398DF85C39B9BC9393CBEE76A5`), and
  `phase13-gated-runtime-bench-v1-repeat.log` (SHA-256
  `2ADE3302183E820A3119F1053AC16800F0CDA7D72FAA4ADFD86868CD442DA44F`).

Standalone native/display present validation:

- Validation was performed at parent commit `6cea19d` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `125 passed, 0 failed`
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `victory-reborn.exe --hw-runtime-present` — `4/4` successes, `0 failures`,
  recorded exit codes `0`. Classification: measured standalone hardware present
  boundary.
- In `4/4`: `32` native frames, `32` submissions and settlements, `32/32` mapped
  readback equalities, `32/32` observed copy fences, and `32/32` stale reclaim
  rejections. Classification: measured probe counters.
- The display boundary produced `32` native intents, `32` policy-only proxy
  intents, `0` rejected frames, `0` fence mismatches, and `0` proxy submissions.
  Classification: measured contract counters, not generated FG frames.
- The probe made `32` successful hidden-window `Present` calls. Copy and
  graphics fence domains stayed isolated in `4/4`. Classification: measured
  DXGI calls and queue-local completed values.
- `streamline_fsr_attached=false`, `fg_kind=policy-proxy-only`,
  `actual_displayed_frames=unavailable`, `displayed_fps_measured=unavailable`,
  and `gameplay_fps_claim=false` in `4/4`. Classification: contract and
  unavailable fields.
- Native previous-frame-wall p50 was `33.325–33.330 ms`, p95
  `33.365–33.403 ms`, p99 `33.387–33.531 ms`, max `33.389–33.586 ms`; direct
  frame wall range was `8.556–33.586 ms`; single-present wall range was
  `5.746–30.305 ms`. Classification: measured standalone `std::Instant`, not
  gameplay pacing, stutter, displayed FPS, or FG timing.
- AutoTune produced `performance`, series-s, `1080 × 1440`, performance upscale,
  FSR policy, native cap `30`, and displayed target `60`. Classification:
  derived policy, not a measured rate.
- Gate observation again had `8/13` usable fields and five unavailable fields;
  counters were `0` evaluations, `33` unavailable results, `1` incomplete
  observation, and `0` failures per run. No sample or pass was produced.
  Classification: measured fail-closed contract.
- Process-scoped dedicated delta was `+35,651,584` bytes and shared delta
  `+4,202,496` bytes while queues, resources, swap chain, and command objects
  remained live. Classification: derived deltas; no release-to-baseline, leak,
  gameplay VRAM, or game-asset claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Physical cores, system RAM, FG
  capability, and allocation stacks are unavailable; ownership is source-traced
  to the registry, provider, probe, frame loop, swap chain, and COM handles.
- Release executable SHA-256:
  `BE37916BAD23131EF169A50B62A881331390DAE79422322ADA363FB76CF6A5E6`.
- Raw evidence: `local-kbm/phase14-hw-runtime-present-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase14-hw-runtime-present-clippy-v1.log` (SHA-256
  `FA65FAB30A594FA838EF41E4900F0457E22CB545677535CD65C9BB8175E11125`),
  `phase14-hw-runtime-present-validation-v1.log` (SHA-256
  `1907E44E274FAC33539D707BE389BF4CD2214F63B5CCDEB1A461DA792EC9A8E8`),
  `phase14-hw-runtime-present-concurrent-stress-v1.log` (SHA-256
  `7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`),
  `phase14-hw-runtime-present-bench-v1.log` (SHA-256
  `2E4062F530850F11BBB0B1CE982360C7779E664343FD5A1146619EED8D87211B`),
  `phase14-hw-runtime-present-bench-v2.log` (SHA-256
  `640457746DD3479C7E16EF49FF400BD6ED198293ABD2B61CB396A292CC0156B6`), and
  `phase14-hw-runtime-present-bench-v1-repeat.log` (SHA-256
  `D1C9FDA7D4807D6BB0BEDA264D19583F6CBA5A5F327128F64F58D76106F4BD89`).

Measured readback wall validation:

- Validation was performed at parent commit `d23f3d9` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `125 passed, 0 failed`
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo build --release -p victory-reborn` — exit code `0`. The earlier probe
  attempt used a stale CP25 release executable and reported the old
  `copy_back_ms=unavailable` label. Those six raw logs are preserved as failed
  evidence and their numbers are not used here.
- `victory-reborn.exe --hw-runtime` and `--hw-runtime-present` — `4/4` successes
  each, `0 failures`, after the release rebuild. Classification: measured.
- CPU-visible mapped-readback wall was `0.003–0.066 ms` in the runtime probe and
  `0.003–0.122 ms` in the present probe. The derived integer `copy_back_ms` was
  `1 ms` in `8/8` corrected runs. Classification: measured interval and derived
  ceiling; not GPU copy duration, gameplay copy-back, displayed timing, or OS
  memory release.
- Both probes now have `9/13` usable gate fields and four unavailable fields:
  `gpu_idle_ms`, `displayed_fps`, `refresh_ms`, and `unbounded_growth`. Counters
  remain `0` evaluations, `33` unavailable results, `1` incomplete observation,
  and `0` failures per run. No sample or pass was produced. Classification:
  measured fail-closed contract.
- Runtime native previous-frame-wall p50 was `2.148–2.767 ms`, p95
  `2.674–3.997 ms`, p99 `2.794–5.625 ms`, max `2.797–5.989 ms`; direct wall was
  `1.153–5.989 ms`. Present probe p50 was `33.326–33.331 ms`, p95
  `33.356–33.377 ms`, p99 `33.360–33.455 ms`, max `33.360–33.495 ms`; direct
  wall was `8.319–33.591 ms`; present wall was `5.725–30.537 ms`.
  Classification: measured standalone `std::Instant`, not gameplay pacing,
  stutter, displayed FPS, or FG timing.
- Runtime process-scoped deltas were dedicated `0` and shared `+2,129,920`
  bytes; present-probe deltas were dedicated `+35,651,584` and shared
  `+4,202,496` bytes while resources remained live. Classification: derived
  deltas; no release-to-baseline, leak, gameplay VRAM, or game-asset claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Physical cores, system RAM, FG
  capability, GPU idle, display refresh, and allocation stacks are unavailable;
  ownership is source-traced to the registry, provider, probe, frame loop, swap
  chain, and COM handles.
- Release executable SHA-256:
  `9DF818440E0A085C3D5C1D18B08243E9DDF483E4B9435CFEF5A2F2CF6CFC1CA4`.
- Corrected raw evidence: `local-kbm/phase15-copyback-release-build-v1.log`
  (SHA-256 `31A59847C1992F648B174F0CD53A097FFE473C73366842857DEAB9E0E22CFB23`),
  `phase15-copyback-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase15-copyback-clippy-v1.log` (SHA-256
  `70F652DF296E350D363FD7FC8A8B3C94BC9BFFEAB814E2661EB137729392A78C`),
  `phase15-copyback-validation-v1.log` (SHA-256
  `50E71E9BDB8EF956329A37DAAB53F0C659CB4131780FA0AA9E7834501C57B189`),
  `phase15-copyback-concurrent-stress-v1.log` (SHA-256
  `7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`),
  `phase15-copyback-gated-runtime-release-v1.log` (SHA-256
  `3C3A94CC9E73022C61616EBFEAAF91117EAAA30E9F872C69985F13873396D94C`),
  `phase15-copyback-gated-runtime-release-v2.log` (SHA-256
  `AF0E2B4CDF100F070652DCBFC859C1E0BF51E5C330F6C9CDA4609F02C8F03A96`),
  `phase15-copyback-gated-runtime-release-v1-repeat.log` (SHA-256
  `9EE9F649911672FAE91205B37651D6BD6E54EA6F0F377602F51D08C4E1E420E0`),
  `phase15-copyback-present-release-v1.log` (SHA-256
  `8689DC33DF30E54AAAEB330CB327031EB6F678926161685D16A0A24BBEE78D8A`),
  `phase15-copyback-present-release-v2.log` (SHA-256
  `55BD505111F7B03458AE84F59437C5D5560C48E7929919E20296E2BF925A3555`), and
  `phase15-copyback-present-release-v1-repeat.log` (SHA-256
  `2C83483FAD787572B87864C634A358889B74E7E863BA5B5522D5266459617120`).
- Preserved stale-artifact failed logs: `phase15-copyback-gated-runtime-bench-v1.log`,
  `phase15-copyback-gated-runtime-bench-v2.log`,
  `phase15-copyback-gated-runtime-bench-v1-repeat.log`,
  `phase15-copyback-present-bench-v1.log`,
  `phase15-copyback-present-bench-v2.log`, and
  `phase15-copyback-present-bench-v1-repeat.log`. Their SHA-256 values are
  recorded in `docs/PHASE1_STATUS.md`.

Derived refresh overhead validation:

- Validation was performed at parent commit `556b78c` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `125 passed, 0 failed`
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo build --release -p victory-reborn` — exit code `0`, before all hardware
  runs. `victory-reborn.exe --hw-runtime` and `--hw-runtime-present` each had
  `4/4` successes and `0 failures`. Classification: measured.
- The runtime-only probe stayed at `9/13` usable fields with `refresh_ms`
  unavailable; the present probe reached `10/13` usable fields with
  `gpu_idle_ms`, `displayed_fps`, and `unbounded_growth` unavailable. Both kept
  `0` evaluations, `33` unavailable results, `1` incomplete observation, `0`
  failures, no sample, and no pass. Classification: measured fail-closed
  contract.
- Measured DXGI `Present` CPU wall was `6.044–30.447 ms`; derived `refresh_ms`
  was `30–31 ms` in `4/4` present runs. Classification: measured call wall and
  derived ceiling; not monitor period, displayed-frame timing, displayed FPS,
  FG timing, or gameplay pacing.
- The derived `30–31 ms` value exceeds the recorded milestone `20 ms` and final
  `5 ms` refresh-overhead thresholds, but no gate failure or verdict is
  reported because three fields remain unavailable and the observation is
  incomplete.
- Present boundary counters remained `32` native intents, `32` proxy intents,
  `0` rejected frames, `0` fence mismatches, `0` proxy submissions, and `32`
  standalone `Present` calls. Classification: measured standalone contract.
- Present probe native previous-frame-wall p50 was `33.325–33.329 ms`, p95
  `33.347–33.384 ms`, p99 `33.348–33.617 ms`, max `33.349–33.735 ms`; direct
  wall was `8.944–33.735 ms`. Runtime-only p50 was `2.242–2.358 ms`, p95
  `2.661–2.809 ms`, p99 `2.677–4.343 ms`, max `2.683–5.039 ms`; direct wall was
  `0.998–3.348 ms`. Classification: measured standalone `std::Instant`.
- Process-scoped deltas were dedicated `0` and shared `+2,129,920` bytes in the
  runtime probe, and dedicated `+35,651,584` and shared `+4,202,496` bytes in
  the present probe while resources stayed live. Classification: derived
  deltas; no release-to-baseline or gameplay VRAM claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Physical cores, system RAM, FG
  capability, actual displayed frames, GPU idle, monitor period, and allocation
  stacks are unavailable; ownership is source-traced to the registry, provider,
  probe, frame loop, swap chain, and COM handles.
- Release executable SHA-256:
  `97051DE89E4419FC8B588F5B49DF0592E469328E18FFB1A5AB683B3DB2B01400`.
- Raw evidence: `local-kbm/phase16-refresh-release-build-v1.log` (SHA-256
  `90E2402846629CDF0B6002BC0D6C17038BA00B9EC790D39B0F914D9D811B1127`),
  `phase16-refresh-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase16-refresh-clippy-v1.log` (SHA-256
  `2482BE61CB464179139EE2DB763FEEFBAC7627FCE56BB52300A765ADA063A1F3`),
  `phase16-refresh-validation-v1.log` (SHA-256
  `35721BBD2E47DDA53BADC01F7B66E41F37EBCE36C906DE9E494A8538D29C73C2`),
  `phase16-refresh-concurrent-stress-v1.log` (SHA-256
  `7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`),
  `phase16-refresh-runtime-v1.log` (SHA-256
  `EA6A361E504A2341D7AC8AA72358BD123FC3188048866D87C98ABA523C20B63B`),
  `phase16-refresh-runtime-v2.log` (SHA-256
  `97B5F39066C28F09FBB234CBE1C006B427B97F739386F3BC4C23347FFF02A420`),
  `phase16-refresh-runtime-v1-repeat.log` (SHA-256
  `1489434D08EA23197E322A822C21E9ACB95E9A13FBC4D225FD9C74D9A0F0157C`),
  `phase16-refresh-present-v1.log` (SHA-256
  `25BF79CF6CD0D5B71747EF1853745E40AD6797D0C70902C181BB7486B5C1619C`),
  `phase16-refresh-present-v2.log` (SHA-256
  `0F801ED16B80A825F7A5DF085B579D2F2A461CADAE41AE96097EC4C43F0CDC97`), and
  `phase16-refresh-present-v1-repeat.log` (SHA-256
  `97511BFBDC67FF45E4EE522EFF92087F5B4EF133D651D4F8A396689525E6A955`).

Live-ledger growth validation:

- Source locations: `apps/victory-reborn/src/bench.rs` samples
  `registry.ledger(0).committed/occupied/authoritative` after each reclaimed
  frame and labels `runtime_growth_observed` plus the gate field as derived;
  `crates/memory/src/ledger.rs` defines the separate live and cumulative
  columns. No cumulative `reclaimed` value and no process-scoped DXGI delta is
  used in the growth decision.
- Validation was performed at parent commit `034c92b` with the checkpoint files
  modified in the working tree; no push, deploy, settings change, readiness
  touch, or game launch occurred. Classification: measured git state.
- `cargo fmt --all --check` — exit code `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean, exit code `0`.
- `cargo test --workspace --all-targets` — `125 passed, 0 failed`
  (`core` 14, `d3d12` 18, `gpu` 16, `memory` 32, `runtime` 45, app 0).
  Classification: measured.
- `cargo test --workspace --quiet concurrent` — 10 repeated runs,
  `4 passed` concurrent tests per run, `0 failed`. Classification: measured.
- `cargo build --release -p victory-reborn` — exit code `0` before all hardware
  runs. `victory-reborn.exe --hw-runtime` and `--hw-runtime-present` each had
  `4/4` successes and `0 failures`. Classification: measured.
- Every run sampled `32` frames with maximum live committed, occupied, and
  authoritative bytes all `0`; derived `unbounded_growth` was `false` in `8/8`.
  Classification: measured live ledger maxima and derived bounded observation,
  not OS, driver, gameplay VRAM, churn, or long-term proof.
- The runtime-only probe reached `10/13` usable gate fields and missed
  `gpu_idle_ms`, `displayed_fps`, and `refresh_ms`. The present probe reached
  `11/13` and missed only `gpu_idle_ms` and `displayed_fps`. Both kept `0`
  evaluations, `33` unavailable results, `1` incomplete observation, `0`
  failures, no sample, and no pass. Classification: measured fail-closed
  contract.
- Mapped CPU-visible readback wall was `0.003–0.578 ms` and derived
  `copy_back_ms` was `1 ms` in `8/8`. Classification: measured interval and
  derived ceiling; not GPU copy duration.
- Present derived `refresh_ms` remained `30–31 ms`, above the recorded milestone
  and final thresholds; no verdict was produced because the observation is
  incomplete. Classification: derived threshold concern.
- Runtime native previous-frame-wall p50 was `2.273–2.408 ms` and present-probe
  p50 was `33.320–33.332 ms`; present wall was `5.942–30.416 ms`. Classification:
  measured standalone `std::Instant`, not gameplay pacing, stutter, or displayed
  FPS.
- Process-scoped deltas were dedicated `0` and shared `+2,129,920` bytes in the
  runtime probe, and dedicated `+35,651,584` and shared `+4,202,496` bytes in
  the present probe while resources stayed live. Classification: derived
  deltas; no release-to-baseline or gameplay VRAM claim.
- Environment: Windows 11 Home `10.0.26200`; Intel i5-12400F with 12 logical
  processors; RTX 3060 driver `32.0.16.2101` dated `2026-10-19`; Cargo release
  profile reported as `optimized + debuginfo`. Physical cores, system RAM, FG
  capability, actual displayed frames, GPU idle, monitor period, allocation
  stacks, and long-term growth are unavailable; ownership is source-traced to
  the registry, provider, probe, frame loop, swap chain, and COM handles.
- Release executable SHA-256:
  `243CB5555B02E9433924F42EE690CE273F9AE6FC4546CDAEDECE5111CE14D352`.
- Raw evidence: `local-kbm/phase17-growth-release-build-v1.log` (SHA-256
  `E7A565C0FBCBD2613DF36FCA7570CC138DB10851FD76078C4C0452D07FFD9758`),
  `phase17-growth-fmt-v1.log` (SHA-256
  `DE978F24F8CE9B1CD0BB30168E9ED3064A492041FA8FF3326F288DB1DFBEBCFB`),
  `phase17-growth-clippy-v1.log` (SHA-256
  `2482BE61CB464179139EE2DB763FEEFBAC7627FCE56BB52300A765ADA063A1F3`),
  `phase17-growth-validation-v1.log` (SHA-256
  `7090B27011CE281B87ED76DB232BB34FB559B970AA77E827111E9E10DC203FFE`),
  `phase17-growth-concurrent-stress-v1.log` (SHA-256
  `7102CC39E795BFECE5A80DE5B473F429B92B925A6FA22A31B652792F41D336C8`),
  `phase17-growth-runtime-v1.log` (SHA-256
  `05E3F7909E6560AF5FC5CCAF094ABCEC0CA80B2C2D93715D42B5E849696C0D85`),
  `phase17-growth-runtime-v2.log` (SHA-256
  `B841C7492AD7D2D4E651552D3FA053D38A69CE530E8BD947B79728404168686D`),
  `phase17-growth-runtime-v1-repeat.log` (SHA-256
  `E9B4DE5E22CE0EDF487573EC36EF3C08D54E9AF18A9838ABE37EDEB7ADF81382`),
  `phase17-growth-present-v1.log` (SHA-256
  `34A3FCF7FCBEAC0372721677BB54FB61FCEA141F76429F0B5220DCBA5EF1B737`),
  `phase17-growth-present-v2.log` (SHA-256
  `B45B438B5F6166254D923DA8CA7704EE244267C17F37411A51E5432C8A6228F7`), and
  `phase17-growth-present-v1-repeat.log` (SHA-256
  `3931D4FB0E68B0ED910D7A42CFC4605ADF4E65F5BE760ECC489F9320A70DB737`).

## Measured improvements

- Synthetic content-equal sharing releases `71,303,168` bytes from four 17 MiB
  duplicate pairs. Classification: measured synthetic allocator counters.
- Synthetic adapter setup and reclaim complete without leaked descriptors,
  residency claims, or committed bytes. Classification: measured synthetic.
- Synthetic streaming deload reduces resident resources `12 → 8` and occupied
  bytes `786,432 → 524,288`. Classification: measured synthetic.
- Synthetic submission completes `64` native frames with `0` rejections and
  submission-order fences. Classification: measured synthetic contract check.
- Synthetic present policy counts `33` displayed frames from `17` native frames
  without submitting any displayed frame. Classification: measured synthetic
  contract check.
- AutoTune emits four explicit mode plans with `0` settings changes.
  Classification: measured synthetic planner output; plan values are inferred
  from source policy, not gameplay measurements.
- Synthetic frame loop counts `32` displayed frames from `16` native frames
  without submitting any displayed frame, settles all fences, and reports the
  gate as unavailable. Classification: measured synthetic contract check.
- Synthetic handoff blocks on an unavailable gate and emits a synthetic-ready
  verdict only from a caller-supplied gate sample, with `0` process starts,
  settings writes, or readiness touches. Classification: measured synthetic
  contract check; no launch was authorized or performed.
- Classified run identity reports `8` missing fields when empty and `8`
  unavailable fields when explicitly absent, with `0` measured fields.
  Classification: measured synthetic contract check; no context was invented.
- Real D3D12 device creation succeeded in `4/4` standalone probes on the RTX
  3060; measured device creation wall time `182.469–298.313 ms`. Classification:
  measured hardware probe setup time, not gameplay frame time.
- DXGI reported dedicated video capacity `12,701,401,088` bytes and shared
  system capacity `8,508,219,392` bytes. Classification: measured hardware
  adapter capacities, not current usage, free VRAM, or a memory saving.
- Process-scoped DXGI current usage is `7,778,304` dedicated bytes and
  `7,938,048` shared bytes in the standalone probe, with query wall time
  `0.005–0.009 ms`. Classification: measured process accounting; it is not a
  gameplay VRAM result and not comparable to synthetic allocator counters.
- A real 4 MiB D3D12 default heap with four placed buffers increased dedicated
  process usage by `4,194,304` bytes and returned to baseline after release in
  `4/4` probes. Classification: measured stage values plus derived delta; heap
  placement is not content deduplication and not a gameplay saving.
- `UnifiedRegistry` committed four real 1 MiB D3D12 resources in `4/4` probes,
  reclaimed all four bytes through generation-checked claims, and returned
  tracked committed bytes and DXGI usage to baseline. Classification: measured
  hardware/registry results with derived deltas; no queues, fences, uploads, or
  gameplay were involved.
- Three real command queues and three queue-local fences were created in `4/4`
  probes; graphics signals did not advance compute or copy fences and all local
  signals became ready. Classification: measured hardware fence state; no
  command lists were submitted and no frame timing exists.
- One real copy command list uploaded and verified `65,536` synthetic bytes in
  `4/4` probes after a queue-local fence. Classification: measured hardware
  byte equality and probe wall time; no game asset, rendering, or frame timing.
- A real two-buffer flip-discard DXGI swap chain was created in `4/4` probes with
  two measured back-buffer handles and zero presents at creation. Classification:
  measured hardware state with derived memory deltas; no rendering or frame
  timing.
- A standalone RTV clear/present workload completed `30` presents and `30` direct
  command lists in `4/4` probes, with graphics fence `30` observed as `30`.
  Derived probe rate was `30.804–30.959 Hz`; frame interval p95 was
  `33.350–33.428 ms`. Classification: measured standalone timing, not gameplay.
- A registry-owned real placed resource accepted two copy-queue submissions,
  verified `65,536` synthetic bytes by mapped readback, completed only its own
  fences, and reclaimed with generation revalidation in `4/4`. Graphics and
  compute fences stayed at `0`. Classification: measured hardware authority and
  byte equality; not gameplay VRAM savings.
- A standalone runtime completed `32` native frames over registry-owned real
  copy frames with `32/32` byte equalities, fence observations, stale reclaim
  rejections, and head-of-flight settlements. Classification: measured hardware
  runtime and registry bookkeeping; not gameplay FPS or displayed FPS.
- A hidden-window native/display boundary completed `32` standalone presents
  with `32` native intents, `32` policy-only proxy intents, `0` proxy submissions,
  and isolated copy/graphics fences. Classification: measured standalone
  integration contract; not generated FG frames or displayed FPS.
- A measured CPU-visible readback wall made `copy_back_ms` the ninth usable
  labeled gate field in `8/8` corrected standalone runs, with the observation
  still incomplete. Classification: measured interval and derived ceiling; no
  gate pass, gameplay FPS, or GPU timing claim.
- A measured standalone DXGI `Present` wall made `refresh_ms` the tenth usable
  field in the present probe, while the derived `30–31 ms` overhead remained a
  documented threshold concern and no verdict was produced.
  Classification: measured call wall and derived ceiling.
- Measured live registry-ledger samples made `unbounded_growth` usable in `8/8`
  runs with all live maxima at `0`, leaving only GPU idle and displayed FPS
  unavailable. Classification: measured bounded window and derived observation;
  no long-term, OS, driver, gameplay VRAM, or churn proof.
- No measured gameplay FPS, VRAM, or stutter improvement exists yet.
  Classification: unavailable.

## Remaining problems

1. Real device, process-memory, heap, placed-buffer, registry-backed, queue,
   fence, standalone upload, swap-chain, clear/present, registry-connected GPU,
   standalone runtime, hidden-window present-boundary, labeled readback-wall,
   standalone refresh-overhead, and live-ledger growth probes now exist.
   Registry-owned work is connected to `FrameLoop` and a standalone present path,
   but the game runtime, complete gate sample, and game frame source remain
   absent, so Phase 1 is not validated in gameplay. Confidence: high.
2. Predictive streaming is a synthetic decision policy only; no real texture
   I/O, camera/zone prediction, or sampled feedback is connected.
   Confidence: high.
3. Synthetic submission, present, AutoTune, frame-loop, and launcher policies
   exist, and one standalone runtime now connects the frame loop to
   registry-owned GPU work, a hidden DXGI present path, derived readback and
   refresh gate fields, and a bounded live-ledger growth observation, but no real
   path connects the remaining gate fields, Streamline/FSR proxy, or
   registry-owned resources to a presented game frame. Only GPU idle and
   displayed FPS remain unavailable; the derived refresh overhead itself exceeds
   recorded thresholds. Confidence: high.
4. E457 preload/readiness remains unresolved for the deployed build; it is not
   touched under this authorization. Confidence: high.
5. Latest resource sample after the live-ledger growth probe: C free
   `20.72 GB`, D free `684.01 GB`, free physical RAM `6.84 GB`, visible RAM
   `15.85 GB`; continued work must remain bounded. Classification: measured.
   Confidence: high.

## Next steps

1. Standalone real D3D12 integration is now explicitly authorized. Device,
   process-memory, heap, placed-buffer, registry-backing, queue, fence, verified
   upload, swap-chain, clear/present, registry-connected GPU, standalone runtime,
   hidden-window present-boundary, readback-wall gate derivation, refresh
   overhead derivation, and live-ledger growth derivation checkpoints are
   complete; the next checkpoint is the two remaining labeled gate fields with
   real Streamline/FSR proxy and GPU-timing evidence.
2. Continue with real proxy-boundary measurements that preserve native-only
   submission and displayed-frame separation before any game path is considered;
   displayed FPS and GPU idle remain unavailable until such evidence exists.
   The derived `30–31 ms` refresh overhead must be treated as a threshold
   concern rather than a pass, and the bounded `false` growth observation must
   not be generalized to long-term gameplay VRAM.
3. Keep the pure gate contract fail-closed until all 13 fields are measured or
   traceably derived from labeled measurements; rebuild and hash the release
   executable before every hardware evidence run.
4. Preserve the checkpoint pattern: fmt, strict Clippy, full tests, repeated
   concurrency stress, and raw hardware/synthetic logs outside the source tree.
5. Do not push, deploy, replace the deployed exe, change settings or readiness,
   clear caches, touch E457 preload, or run the game without separate explicit
   authorization.
