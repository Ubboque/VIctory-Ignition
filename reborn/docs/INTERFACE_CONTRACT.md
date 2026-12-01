# Shared interface contract

This is the ownership contract for every development agent and subsystem. If a
new requirement conflicts with it, stop and record the conflict; do not silently
redefine ownership in one crate.

## 1. Resource ownership

- `victory-reborn-core` defines identities and state only.
- `victory-reborn-memory::UnifiedRegistry` owns resource identity, authority,
  lifetime, dirty ranges, descriptor/command reference counts, and outstanding
  fence serials.
- `victory-reborn-memory::BackingProvider` owns physical backing bytes. The
  registry records a `BackingId`; it does not assume a shared heap deduplicated
  data.
- A resource has four independent axes: `Authority`, `BackingState`,
  `Temperature`, `Lifetime`. `Hot` is recency, never authority. `Lifetime` is a
  set of predicates: `referenced` and `in_flight` can overlap and are not
  exclusive states.
- Multiple logical views may share one authoritative backing. The owner records
  the backing and view reference count; views record `backing_owner` and offset.
  Shared heap placement is never treated as data deduplication, and view bytes
  are never added to the ledger.
- Content-equal sharing is explicit and fail-closed. A duplicate committed
  backing may become a coherent view only after byte-for-byte proof, generation
  validation, coherent authority, empty dirty ranges, and no descriptor,
  command, view, fence, or mirror dependencies. A provider that cannot expose
  committed bytes must reject the comparison rather than assume equality.
- Separate full copies are recorded as `duplicate` bytes in their own column.
  Diagnostic attribution (`memtel::ALIVE`, `by_site()`) is not additive with
  backing audits or ledger owner bytes.
- Every published handle carries a `Generation`. After reclaim or descriptor
  reuse, a stale generation must fail closed.

## 2. Demand-driven backing

- `declare()` reserves identity only; it commits no bytes.
- `materialise()` is the only registry entry point that commits backing.
- `share_identical_backing()` never commits. It only releases a proven duplicate
  and repoints its owner record as a view under the existing shard → backing
  lock order.
- Concurrent first access is coalesced by the owning shard; duplicate backing
  for one resource generation is forbidden.
- CPU writes are recorded as dirty ranges. Ranges are merged and bounded.
- GPU authority means no full CPU copy is retained unless a real CPU access
  materialises one.
- Reclamation requires: cold temperature, no descriptor/command refs, no
  outstanding fences, generation validation, then release/decommit.
- There is one bounded reclamation path: pool release → decommit → reuse →
  empty-heap reclaim. A separate `Evict` shortcut or default
  `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT` placement is forbidden.
- `committed - touched` is not a reclaimability signal. Pressure policy,
  generation, and outstanding work decide whether bytes can be released.

## 3. Synchronization

- The registry performs no blocking GPU waits.
- A fence observation is valid only with its producing `QueueId`. Serials from
  different queues are never compared or cleared. `complete_fence()` is called
  only after the wait has completed outside registry locks.
- Required wait sequence is exactly: claim under lock → release locks → wait →
  reacquire → validate generation → retry instruction.
- No registry, descriptor, or submission lock may be held across a fence wait.
- There is no global GPU drain on the present fast path. Present waits only its
  own frame fence. The full-drain `Host::settle` is not a present-path shortcut.
- No additional fence/event wait, `settle_now()`, `LANE.drain()`, `LANE.wake()`,
  second `tick_present()`, or diagnostic lock may be inserted between FG markers
  and DXGI Present.

## 4. Descriptors and residency

- Descriptor slots are generation-checked. Stale publications are rejected.
- Descriptor exhaustion must fail closed and be reported. A stale slot is never
  substituted for a valid binding merely to keep a draw alive.
- Residency budgets preserve mandatory FG, upscale, render-target, and
  transient reserves before speculative streaming.
- DXGI budgets are inputs, not assumptions about permanently available VRAM.
- PCIe-visible memory is never treated as equivalent to local VRAM.
- The synthetic GPU adapter keeps descriptor slot generations separate from
  resource generations. `bind_descriptor()` returns the slot generation, and
  `unbind_descriptor()` requires that generation. A failed descriptor
  publication releases the registry reference it acquired.
- A device adapter must receive authoritative `local_used` from the caller. A
  benchmark proxy is labelled as such and is never reported as DXGI evidence.
- Predictive streaming is bounded and fence-gated. Deload requires no reference,
  no in-flight work, and no prediction claim; it cannot be used to hide missing
  geometry or invalid textures.
- Streaming decisions are emitted by `StreamPlanner`; committing, residency,
  descriptor binding, and release remain with `SyntheticGpuAdapter` and the
  registry. Bounds are independent: history capacity, lookahead, speculative
  byte cap, host pressure, and per-frame candidate count. A failed prediction
  claim or registry dependency check fails closed.
- A stream deload candidate is not a deletion. It must pass the same
  `claim_reclaim()` → external wait → `finalize_reclaim()` sequence as any other
  resource, with generation revalidation.

## 5. Runtime and telemetry

- Native frame IDs are distinct from displayed/FG frames. FG does not enter
  native frame statistics or open a submission frame.
- FG inputs are bounded, published in native submission order with the producing
  fence, and consumed only when they match the current native frame. Older inputs
  are discarded; a present without a fresh input clears FG tags and displays one
  native frame.
- Present timing fields are caller-supplied and optional. An unavailable field
  remains unavailable; present policy never substitutes a threshold or synthetic
  estimate for a measurement.
- `SubmissionQueue` publishes one queue-tagged fence per native frame. Settlement
  is head-of-flight only so deferred writes and retirement keep submission order;
  a later matching fence is rejected rather than applied early.
- In-flight, item, and byte limits are policy bounds, not measured device
  capabilities. Rejected submissions fail closed and are counted; they are never
  silently dropped.
- Frame stats are bounded and record 50/100/250/500/1000ms thresholds.
- The four graphics modes remain explicit. AutoTune is a pure planner: it returns
  a mode plan and never writes settings or environment variables. Its native
  cap, displayed cap, resolution, and budgets are source-derived policy values,
  not measured results.
- Telemetry sinks are passed explicitly; no global mutable counters.
- Gate evaluation consumes supplied measurements only. It never infers a
  measurement or marks a run as passing from defaults. `Unavailable` is not a
  pass; it is a missing measurement.
- `FrameLoop` is the synthetic ordering layer for AutoTune plan, native
  submission, FG input publication, present, native-only frame statistics, and
  explicit head-of-flight settlement. It owns no threads and performs no waits.
- A frame-loop preflight rejects oversized item lists or an unavailable FG input
  slot before opening a submission frame, so rejection cannot leave an open
  native frame behind.
- A frame loop reports `Unavailable` when no gate sample is supplied; it never
  fabricates a sample to produce a gate result.
- `LauncherModel` is an in-memory policy verdict only. It consumes plan, frame
  counters, and a caller-supplied gate status; it never reads or writes settings
  or environment variables, changes readiness markers, starts a process, or
  deploys.
- `SyntheticReady` is not authorization to launch. A missing plan, unavailable
  gate, failed gate, absent synthetic frames, rejected frames, rejected
  settlements, or mode mismatch each block in memory before any external action.
- `RunIdentity` requires all eight context fields (commit, working tree,
  executable hash, settings, hardware, driver, workload, gate config). Each
  `LabeledValue` must carry its own evidence class; `Unavailable` is an explicit
  absence and never a value, a default, or a pass. No class may be promoted.
- A run identity must state commit, working tree, executable hash, settings,
  hardware, driver, workload, and gate configuration. Derived, estimated,
  inferred, and measured numbers are labeled separately.

## 6. Lock order

The only currently permitted nested order is:

```text
registry shard -> backing provider
```

No other subsystem may acquire a registry shard while holding a descriptor,
submission, presentation, or allocator lock. New lock orders require an update
to this document plus a parallel contention test.

## 7. Flag policy

The rebuild does not add one switch per internal decision. Policy belongs in
`RebuildConfig` and presets. Diagnostics are feature-gated and must not change
production behavior.

## 8. Real D3D12 boundary

- `victory-reborn-d3d12` is the only crate permitted to contain unsafe Windows
  API bindings. The synthetic crates keep `#![forbid(unsafe_code)]`.
- A real device is created only by an explicit opt-in probe. Default workspace
  tests and synthetic benchmarks must not create a device.
- DXGI `AdapterDesc1` memory fields are adapter capacities reported by the
  driver. They are measured capacities, not current VRAM usage, free VRAM, or a
  Project 10GB result.
- `IDXGIAdapter3::QueryVideoMemoryInfo` results are process-scoped OS accounting
  values with budget, current usage, available-for-reservation, and current
  reservation. They must be reported as process-scoped measurements, never as
  total GPU memory, an allocation attribution, a synthetic saving, or a
  gameplay VRAM result.
- Software adapters do not satisfy the hardware probe. A successful probe must
  report adapter identity, LUID, node count, accepted feature level, and
  creation wall time with explicit evidence classes.
- Real heaps, resources, queues, fences, descriptors, uploads, and swap chains
  must preserve the registry ownership, queue-scoped fence, descriptor
  generation, and no-wait-under-lock contracts above. No game process, deployed
  executable, settings, readiness marker, or cache is touched by integration
  probes.
- Multiple placed `ID3D12Resource` objects in one `ID3D12Heap` share backing.
  That is heap placement only; it is not byte-for-byte content deduplication and
  must never be reported as proven data sharing.
- `GetResourceAllocationInfo` fields are measured device values. Aligned stride
  and heap size are derived. Actual commitment must be confirmed with
  process-scoped `QueryVideoMemoryInfo` before/after creation and after release.
- A real `BackingProvider` may own physical D3D12 heaps and resources, but
  `UnifiedRegistry` remains the only authority for identity, dirty ranges,
  views, fences, reclaim claims, and generation bumps. Read-only registry
  diagnostics must not expose mutable backing access.
- A D3D12 default-heap provider has no CPU mirror. Content equality without a
  verified readback is `false`; it is never treated as proven sharing.
- Registry reclamation still follows claim → external fence wait when required →
  `finalize_reclaim()` with generation revalidation. A probe with no GPU
  submission must state that no fence wait is required rather than inventing
  one.
- Each real command queue owns one real fence object. A signal on a graphics
  queue must never advance a compute or copy queue fence. Queue type ordinals
  are measured D3D12 values, not FPS or submission counts.
- A fence wait result is reported as ready or timeout with the needed and
  observed values and wall time. A zero-millisecond result from `std::Instant`
  is still measured but may be below timer granularity; it is not frame time.
- A real upload probe may submit exactly one command list and one queue-local
  fence signal. Byte equality must be proven from mapped readback bytes only
  after that fence completes; a deterministic synthetic payload is not a game
  asset and proves no gameplay content deduplication.
- DXGI deltas taken after probe-local resources are dropped but while the device
  and queue remain live are process-scoped OS accounting values. A nonzero delta
  must be reported as measured without claiming retained game VRAM, a leak, or
  release to baseline.
- Upload resources, command allocators, command lists, and readback buffers must
  be probe-local with source-traced ownership and lifetimes. No descriptor,
  pipeline, shader, texture, or swap-chain cache path may be implied by a buffer
  upload checkpoint.
- A swap-chain probe may create a hidden window and a real flip-discard chain,
  but must report zero presents, zero submitted command lists, and zero render
  target views unless those operations are separately implemented. Back-buffer
  resources remain swap-chain-owned; `GetBuffer` references are held only for
  measurement and must be dropped before the final memory query.
- DXGI swap-chain descriptors, back-buffer indices, resource dimensions, and
  formats are measured hardware facts. A current back-buffer index is not a
  frame count, and swap-chain creation is not rendering or frame timing.
- Streamline and FSR proxies must not be implied by a bare DXGI swap chain. A
  swap-chain checkpoint must state `streamline_fsr_attached=false` until an
  explicit proxy integration checkpoint exists.
- A render-target/present probe may create RTVs and submit one direct command
  list per native probe frame, but it must report exact present and submission
  counts and wait only the graphics queue's own fence. A newly created command
  list must be closed before the first allocator reset.
- Standalone clear/present interval and rate numbers are measured or derived
  from the probe's own `std::Instant` calls. They are never native gameplay FPS,
  displayed FPS with frame generation, or stutter evidence. A checkpoint must
  print `gameplay_fps_claim=false` until a real game-frame source exists.
- Registry-connected GPU work may commit real D3D12 backing only through
  `materialise()`. The registry retains resource identity, authority, dirty
  ranges, fence records, lifetime, and reclamation; a provider must never
  become a second authority.
- `submit_gpu_write()` records a queue-and-serial fence. Only after an external
  queue-local fence wait may `complete_fence()` clear that queue's serials.
  Signals and completions from one queue must never advance another queue's
  fence, and a checkpoint must report the unaffected control queues.
- Byte equality for real GPU backing is proven only from mapped readback after
  the producing queue's fence completes. A deterministic synthetic payload is
  not a game asset and proves no gameplay content deduplication.
- A readback wall used for `copy_back_ms` must start only after that queue-local
  fence completes and must cover only mapped CPU comparison and unmap. It stays
  measured probe timing; a derived integer gate field built from its ceiling
  must remain labeled derived and must not be called GPU copy duration, gameplay
  copy-back, or OS memory release.
- Release-exe hardware evidence requires a rebuilt binary and a recorded
  SHA-256. Logs produced by a stale executable are failed evidence and must be
  preserved as such rather than mixed into the current checkpoint.
- Reclamation must use `claim_reclaim()` → external fence wait →
  `finalize_reclaim()` with generation revalidation. Bytes returned by that
  path are registry/provider bookkeeping; they are not OS release-to-baseline,
  game VRAM savings, or a leak claim.
- Probe-local upload, readback, allocator, and command-list objects remain
  outside registry authority and must be labeled by source-traced ownership.
- A standalone runtime integration may feed `FrameLoop` from a hardware-detected
  `HardwareProfile`, but every unavailable profile field must remain explicitly
  unavailable. AutoTune output stays derived policy; it is never a measured FPS
  or memory result.
- One native `FrameLoop` item fence must correspond to one real queue-local
  fence when the probe connects both. Settlement remains head-of-flight and may
  occur only after that real fence completes outside registry locks.
- A measured native timing input may be the previous standalone probe frame's
  wall time. It must be labeled as probe timing, never as gameplay frame pacing,
  displayed FPS, or stutter evidence.
- Present policy attached to such a runtime may count native and displayed
  policy frames, but actual displayed frames remain unavailable until a real
  swap chain and FG proxy are measured. `streamline_fsr_attached=false` is
  required until that proxy checkpoint exists.
- Gate sampling in an integrated runtime must call the pure evaluator with an
  explicit `None` until a measured sample exists; `Unavailable` is reported and
  counted, never converted into a pass.
- A labeled gate observation must carry an evidence class and source for every
  final-gate field. Only `Measured` or `Derived` fields with values are usable;
  `Estimated`, `Inferred`, and `Unavailable` fields fail closed.
- `evaluate_observation()` may produce a `GateSample` only when all fields are
  usable. An incomplete observation has no sample, no pass, and no evaluator
  failure count derived from missing data.
- Derived gate fields must be traceable to labeled measurements, such as FPS
  from measured frame walls or percentiles from native frame samples. A policy
  threshold or default is never a derived gate measurement.
- `refresh_ms` means refresh overhead, not monitor refresh period. It may be
  derived only from a measured `Present` CPU wall taken after the graphics
  fence completes, and must be labeled as standalone present overhead. If no
  swap chain or measured present exists, it stays unavailable.
- `unbounded_growth` may be derived only from measured live registry-ledger
  samples across the observed frame window. Cumulative `reclaimed` bytes,
  process-scoped DXGI usage, and driver-managed memory are excluded from that
  decision. A false result is bounded to the sampled window and is not proof
  about game VRAM, allocation churn, OS commit, or long-term retention. The
  field stays unavailable if no live samples exist.
- `FrameLoop::evaluate_gate_observation()` counts incomplete observations as
  unavailable and reports them separately from evaluated samples and failures.
- A native/display boundary may expand one accepted `PresentPlan` into one
  native intent and bounded policy-only proxy intents. Proxy intents must reuse
  the native submission fence, never open a `SubmissionQueue` frame, never
  signal a fence, and never enter native frame statistics.
- Stale or repeated native frame IDs, mismatched FG frame/fence identity, and
  zero display counts must be rejected before any display intent is published.
- A real standalone present adapter may create a hidden swap chain and call
  `Present` at most once per native intent. It must signal and observe only its
  own graphics-queue fence; graphics signals must not advance copy or compute
  fences, and submission fences must not advance the graphics fence.
- Swap-chain back buffers remain swap-chain-owned. A probe may hold COM
  references for RTVs and measurement, but must label that ownership explicitly
  and must not commit those bytes through the registry.
- Actual displayed frames, Streamline/FSR attachment, FG capability, display
  refresh, and gameplay FPS stay unavailable until a real game proxy is
  measured. Successful standalone `Present` calls are measured probe calls, not
  displayed-frame or gameplay evidence.

## 9. Standalone timestamp and display observers (CP30)

- `TimestampProbe` owns one reusable pair of direct-queue timestamp queries and
  a 16-byte logical readback buffer. These are source-traced probe objects, not
  registry backing, authoritative title data, deduplication or a memory saving.
- Query resolution is recorded in the existing native graphics command list.
  The producing graphics fence must complete before mapping. Timestamp mapping
  takes place after Present; no extra submit or blocking wait is introduced.
- A present session retains its producing command queue identity and rejects a
  different graphics queue before allocator reuse. Device-removal fence
  sentinels are errors, never successful completion or valid signal targets.
- `QueueTimingWindow` is a bounded pure reducer. It compares only consecutive
  native frames and increasing fences from the same queue/frequency. Missing,
  stale, reversed or discontinuous observations break comparison continuity.
- GPU timestamp deltas measure bracketed command-list execution. Inter-list
  deltas measure a queue timestamp gap, not device-wide GPU idle or proven CPU
  starvation. Other queues, scheduler latency and stopped idle clocks remain
  outside that observation. `gpu_idle_ms` stays unavailable for that evidence.
- `DisplayWindow` accepts only an explicitly visible standalone source with
  consecutive nonzero present IDs, advancing aligned refresh/QPC samples and a
  consistent QPC frequency. Errors, repeated/skipped IDs, rollover, hidden
  windows and disjoint samples invalidate the current window.
- Even a valid standalone display rate is not the game/FG-proxy gate source.
  The existing displayed-FPS gate stays unavailable until that source exists.
  No native/display frame or gate ownership is transferred to either observer.
- These additions do not relax any earlier ownership, lock-order, reclamation,
  no-game, or evidence-class requirements. The remaining full GPU-idle and
  game/FG-display measurement requirements are explicitly unfinished.

## 10. Integrated native mesh renderer (CP31)

- `SceneRenderer` is a stateful D3D12 boundary, not a second resource registry.
  Geometry is declared/materialised only through `UnifiedRegistry`; command
  references are acquired before physical resources are obtained. One renderer
  owns one graphics queue/fence domain, allocator/list, native shader pipeline,
  bounded upload/verification buffers, pixel readback, RTVs and back-buffer COM
  references. Other queues must not reuse its registry queue identity.
- Upload completion requires a real producing-fence observation plus complete
  byte-for-byte mapped readback before `complete_upload()`. A draw records a
  read-only producing fence through `submit_gpu_read()`, which preserves content
  authority. Read fences block reclamation and only their own queue completes
  them. No registry/descriptor/submission lock is held during either wait.
- Shared views may not be withdrawn while descriptor, command, child-view or
  GPU-fence dependencies remain. The backing owner retains its view reference
  until safe withdrawal. Renderer bindings currently support only full-size,
  zero-offset immutable vertex assets; unsupported subrange bindings fail.
- Generated scene zone pairs may share an explicit view of one immutable asset
  by known asset identity. This is not automatic content deduplication between
  independently committed GPU resources. That operation continues to require
  the provider's byte-equality proof; the D3D12 provider still fails it closed.
- A new resource generation resets old stream prediction/claim history. An
  expired stride no longer pins a resource indefinitely after the idle period;
  active prediction claims still prevent deload. Planner deloads remain only
  candidates for registry claim/finalize or dependency-checked view withdrawal.
- Every accepted Prefetch can drive a real bounded upload before use. Required
  geometry that cannot fit the local resource cap or the measured DXGI budget
  after reserves fails; a missing resource is never silently replaced.
- The application composes streaming, registry, real shader/buffer bindings,
  drawing, pixel verification, native presentation and FrameLoop settlement.
  First previous-frame timing is unavailable and excluded, rather than filled
  from a nominal cap. Native histories remain bounded and FG policy is disabled
  for this native-only path. Device-wide idle/displayed-FPS gates stay absent.
- Native HLSL compilation is not Xbox shader translation. Texture descriptors,
  general scene assets, asynchronous multi-frame scheduling, upscaling and real
  Streamline/FSR integration remain separate work. No game launch is implied.
- Failed in-flight work retains its bounded D3D12 object capsule until process
  exit when completion cannot be proven. It cannot release/reuse those objects
  as successful work. Hardware timeout/device-removal injection is not yet a
  validated recovery scenario; the application stops on an error.

## 11. Registry-owned textures and materials (CP32)

- `core::resource::Texture2d` defines validated RGBA8 dimensions/mip count only.
  Registry declaration stores that shape atomically with identity. It commits
  no backing; materialise remains the only commit entry point.
- Texture backing belongs to the provider. Full-chain physical allocation is
  distinct from initialized mip content. Neither initialized mip bits nor
  logical byte counts imply sparse allocation or total process/GPU commitment.
- A mip becomes initialized only after its producing graphics fence completes
  and every packed texel row passes mapped readback comparison. Uploads pin the
  owner, preserve subresource states and reuse bounded staging. Repeated writes
  to initialized immutable mips are rejected. Reclaim resets initialized bits.
- Texture views require matching shape and zero offset. Their mip readiness
  resolves through the live backing owner; stale owner/backing generations fail.
  General content-equal sharing also requires equal shape and initialized mask,
  followed by the existing complete byte-equality proof.
- A textured draw pins command and descriptor references before physical lookup.
  The SRV exposes only a fully initialized contiguous mip suffix. Descriptor
  generations must match the resource binding until the graphics fence finishes.
  A missing/uninitialized texture fails rather than becoming a placeholder.
- One reusable SRV slot and point sampler support the current standalone
  material path. Multi-material scenes and general texture formats require
  further integration; CP33 adds the bounded asynchronous copy path described
  below.
- The development objective is sustained 30 FPS native in representative
  gameplay alongside Project 10GB. Native excludes generated frames. Generated
  scenes and synchronised Present rates cannot establish that objective.
  Device-wide idle and displayed/FG FPS stay unavailable without their genuine
  measurement paths, and the final gate remains fail-closed.

## 12. Asynchronous transfers and probe measurement (CP33)

- `victory-reborn-d3d12::transfer::TransferQueue` owns COPY-queue submission,
  staging and readback verification. It never owns resource identity, content
  authority or reclamation; those remain in `UnifiedRegistry`.
- At most two batches and eight items per batch are retained. Every target has
  an exclusive registry transfer claim and a retained resource/heap lease for
  the batch lifetime. Claims block publication, descriptors, commands, readers
  and reclamation until the producing COPY fence completes and every transferred
  row is verified. A failed verification poisons the path.
- Required first use may wait only for its own COPY batch, outside registry
  locks and before draw binding/Present. Speculative and refinement uploads use
  nonblocking polling. No graphics/compute queue drain is introduced.
- The current zone's refinement is submitted after Present and its graphics
  fence. The next independent zone may be prefetched during the current zone;
  a pair mate is excluded until the owner's full mip chain is verified and
  shareable. A shared view is never published over partial content.
- A measured native frame must not perform synchronous diagnostic stdout I/O.
  Frame-loop diagnostics are buffered and written outside the frame; a
  redirected console write can block for hundreds of milliseconds and would be
  misattributed to preparation, streaming or Present. A periodic report reuses
  the frame-start DXGI budget sample rather than issuing a second driver query
  inside the frame.
- Phase and copy-subphase walls are diagnostic measurements of this probe, not
  gameplay profiling. The hidden `Present(1)` rate is standalone pacing, not
  displayed/FG/native gameplay FPS; the final gate remains unavailable.
- `set_present_sync(0)` requests `Present(0)`, but a hidden swap chain may remain
  compositor-paced; the measured Present wall must be reported, not assumed to
  be uncapped. `set_present_enabled(false)` removes presentation for a
  CPU/GPU-only loop and must be labeled as such. It is never a presented or
  displayed-FPS measurement. `DrawTimings` reports CPU submit and GPU fence
  wait separately from command recording and Present.

## 13. Live standalone execution and compatibility (CP42)

- The launcher retains executable verification and explicit symbolic import
  resolution. Unknown imports block before entry. It never substitutes a
  fixture, returns native legacy function pointers or clears integrity flags.
- A live execution host receives bounded guest frame declarations while the
  cached CPU is paused at an explicit HLE call; the CPU resumes only after
  success or precise failure. Recursive guest-thread execution uses the same
  boundary. Periodic desktop event service holds no registry/queue lock.
- `reborn.dll!SubmitFrame` is a documented limited Reborn application ABI. It
  cannot be advertised as Xbox D3D12.X command translation. Existing fixture
  records without resource addresses/frame boundaries fail on the live path.
- `CommandTranslator` validates guest identity/usage and `ResourceTable` maps
  identities to registry handles. `UnifiedRegistry` alone owns GPU resource
  backing/readiness/lifetime. Bounded source digests guard immutability; they
  never establish GPU content equality or deduplication savings.
- Upload publication still requires COPY fence completion and full byte
  verification. Batch admission includes alignment/pitched rows. Application
  drawing reuses existing pins/graphics fences and disables diagnostic geometry;
  fixture/stress rendering retains its existing verification default.
- Main-image PROCESS_ATTACH TLS callbacks run through checked guest execution
  before entry. Static TLS, module/DllMain and thread callback coverage remain
  separate requirements. No parsed callback may be counted as executed.
- Checked CRT byte/string services use only guest memory. Writes preserve code
  generation invalidation. Bounded traces retain an exact total without growing
  indefinitely. Unsupported waits and invalid handles do not produce success.
- A presented regression frame is not game boot or a functional menu. Actual
  game FPS, device-wide idle, displayed/FG FPS and the complete performance gate
  stay unavailable without the necessary measurements. Targets remain under
  10 GB committed RAM, sustained 30 native FPS and 60 displayed FPS with FG.
