# CP40 — cached execution and first integrated boot

CP40 connects the previously separate loader, CPU, runtime and renderer work
into one executable path. The only executable used is the generated,
repository-owned PE32+ integration fixture. **No title binary, title content,
DRM bypass, platform-security bypass or legacy native loader is involved.**

## Scope and boot level

| Milestone | Result | Evidence |
|---|---|---|
| Level 0 — executable validated | achieved (fixture) | Reborn PE32+ validator, 6,656-byte generated image |
| Level 1 — guest image loaded | achieved (fixture) | `image_base=0x140000000`, entry `0x140001000`, 1,064,960 mapped bytes |
| Level 2 — entry point executing | achieved (fixture) | 62 instructions through the block backend |
| Level 3 — runtime initialised | achieved (fixture) | lifecycle, 7 HLE traps, two guest threads |
| Level 4 — graphics commands received | achieved (fixture) | two guest-authored draw records, source threads 1 and 2 |
| Level 5 — first frame presented | achieved (fixture) | native D3D12 readback, verified non-black application-command frame |
| Level 6+ — menu/gameplay | not attempted | no authorised title or title assets are present |

This is a **fixture boot, not game boot**. `cp40_boot_result` prints both
`fixture_boot=true` and `game_boot=false` so the distinction cannot be lost.

## Cached CPU backend

`GuestMachine::enable_block_backend()` selects the CP40 backend. It decodes up
to 32 instructions into a basic block, reuses the decoded block by guest RIP,
and ends a block at direct/indirect control flow. The original interpreter path
remains selectable and is the differential reference.

The cache has these properties:

- blocks are keyed by guest entry address and carry the image's current code
  generation;
- executable-section writes advance `LoadedImage::code_generation`; data writes
  do not;
- a generation change clears the bounded cache before the next block lookup;
- a guest code write detected inside a running block exits that block
  immediately;
- the cache is capped at 16,384 blocks so a pathological guest cannot grow host
  memory without limit;
- fast operations cover direct register/immediate integer arithmetic, logic,
  compares, flags, direct/indirect control flow, stack operations, extension
  moves and the common SIMD subset; anything else falls back to the checked
  interpreter for that instruction.

### Measured throughput

Both backends run the identical two-million-instruction generated loop:

```
cargo run --release -p victory-reborn -- --execution-bench
interpreter_bench backend=reference instructions=2000003 ... instructions_per_second=9633517
interpreter_bench backend=block-cache instructions=2000003 ... instructions_per_second=141104636
```

The exact release run above measured **9.63M/s reference** and **141.10M/s
block-cache**, about 14.6× on this workload, with 999,998 block hits and 3
misses. A later release run measured 9.36M/s and 129.76M/s, so the honest
observed range is 129.76–141.10M/s for the block backend. The milestone targets
were 50M/s (achieved), 100M/s (achieved), and 250M/s (not achieved). Earlier CP39
runs measured 15.7–16.1M/s for the reference on the same class of loop, so
machine load accounts for some run-to-run variance. The benchmark is a
self-authored loop, not title or gameplay performance.

## Instruction and runtime coverage

Implemented and differentially tested:

- integer `mov/lea/add/sub/xor/and/or/inc/dec/neg/not/cmp/test`, shifts are not
  yet implemented;
- GPR aliasing and 32-bit zero-extension; high-byte register aliases fail
  closed;
- zero, carry, sign, overflow and parity flags for the implemented arithmetic
  and compare families;
- conditional branches: `je/jne/jb/jae/jbe/ja/jl/jge/jle/jg/js/jns/jo/jno/jp/jnp`;
- direct and register/memory-indirect jumps and calls, bounded stack operations,
  `leave`, `xchg`, `xadd`, `cmpxchg`;
- SSE/SSE2 subset: `movd/movq/movdqu/movups/movaps`, `pxor/por/pand`,
  `paddd/psubd`, scalar and packed float add/sub/mul/div, `comiss/ucomiss`;
- console-only `clzero`, bounded `clzero` loops, `clwb`, `rdpid`, `rdpru`,
  `monitorx`, `mwaitx`, SSE4a `extrq/insertq`.

Still partial or unsupported, and reported as such by
`victory_reborn_loader::compatibility_ledger()`:

- SSE4/AVX/VEX/YMM execution, general shifts and multiply/divide families;
- recoverable page faults, Windows SEH, APCs and guest TLS callback execution;
- events, mutexes, semaphores and wall-clock timeout preemption; timeout-0 polls
  and infinite cooperative waits are implemented;
- complete kernel handle table and the wider Win32/XGameRuntime API;
- title storage/files, title audio protocol, title input mappings and modules;
- title command translation, title assets and title PSO/root-signature
  consumption.

`lock`-prefixed operations execute with correct value semantics, but the guest
scheduler is cooperative, so no host concurrency primitive is claimed.

## Persistent renderer session

`--integrated-boot` creates **one** device, command queue, swapchain,
`SceneRenderer`, `UnifiedRegistry`, `TransferQueue` and descriptor/pipeline set
for the whole run. It does not recreate them per draw or per frame. The path:

1. validates and loads the generated PE;
2. starts the runtime lifecycle and resolves the five symbolic HLE imports;
3. executes the guest entry and produces two guest-authored draw records;
4. validates opcode, slot, index count and tint before native ownership;
5. reads vertex, index and RGBA8 texture bytes from the guest PE data section
   and uploads those guest-owned bytes through verified COPY transfers;
6. binds and draws through the persistent renderer;
7. checks native readback coverage;
8. presents sustained frames using the same guest-authored draw set.

The frame uses guest-owned geometry and texture bytes, not the benchmark scene
generator. The current fixture exits after producing its command set, so subsequent frames
replay that guest-authored set. They are **not** a running game loop; the
telemetry says `frame_source=guest-authored-command-replay`. This is why the
result is Level 5, not Level 7/8.

## Measured integrated run

Command:

```
cargo run --release -p victory-reborn -- --integrated-boot --frames 120 --width 1280 --height 720
```

Observed on this machine:

```
cp40_guest_assets vertices_bytes=108 index_bytes=12 texture_bytes=256
  texture2_bytes=256 source=guest-image-data
cp40_milestone level=5 status=first_application_frame_presented frame=0
  command_draws=2 non_black=16320 unique_colors=277 time_to_first_frame_ms=278.785
cp40_telemetry frames_drawn=120 native_fps=30.231
  frame_ms_p50=33.330 p95=33.502 p99=33.977 p99_9=34.575
  draws_recorded=240 gpu_ms_avg=2.282 present_ms_avg=30.441
  hle_dispatch_ms=0.043800 thread_schedule_ms=0.012600
cp40_memory committed_bytes=389242880 working_set_bytes=367063040
  dedicated_vram_bytes=33767424 shared_gpu_bytes=301760512
  committed_delta_bytes=4247552 dedicated_delta_bytes=471040
cp40_upload elapsed_ms=1.870 staging_bytes=268435456 copy_items_verified=4
  textures=2 texture_mask=0x1 texture2_mask=0x1 source=guest-image-data
cp40_registry scratch_handle=90001 reclaimed_bytes=4096 live_resources=4
cp40_boot_result level=5 fixture_boot=true game_boot=false
  sustained_frames=120 frame_source=guest-authored-command-replay
```

That clears the CP40 fixture objective of 15 native FPS, stays below 10 GB
committed memory and below 2 GB shared GPU memory, and shows no uncontrolled
growth across the sampled run. The hidden-window Present path is DWM-paced; no
displayed-60-FPS or frame-generation claim is made. Hard page-fault counts are
not available from the diagnostic boundary and are printed as unavailable, not
invented.

A 300-frame run measured 30.093 FPS, P50 33.334 ms, P99 33.751 ms,
committed 388,841,472 B (+4,243,456 B over the sampled frames), dedicated VRAM
33,767,424 B (+471,040 B) and unchanged shared GPU memory. That is bounded
steady-state memory over the fixture run, not a multi-hour title soak.

## First boot attempt and blocker

No supplied game executable, title content, license/authorisation proof or
required dependency set exists in the repository or workspace. Therefore a
genuine title boot is not attempted, and no DRM, platform-security, licensing or
other access control is bypassed. The reproducible authorised fallback is the
generated fixture above. The exact blocker is:

`no_supplied_authenticated_authorised_title_binary_or_dependencies`

A future authorised attempt must use the same `--integrated-boot`-equivalent
architecture, with title command translation and assets supplied separately;
nothing in this checkpoint claims that path already works for a game.

## Tests and checks

CP40 adds tests for block/interpreter equivalence, code-generation invalidation,
condition flags, indirect flow, logical/atomic forms, SSE moves/scalar/packed
ops, stack boundaries, SIMD-adjacent register semantics and deadlock reporting.
The full workspace suite passes **235 tests with 1 ignored**, and strict Clippy
passes with `-D warnings`.

## Rollback

- CP40 work starts from `d5e31480` (CP39).
- `cp39-checkpoint` points at `d5e31480`.
- `cp38-checkpoint` points at `56f9ea6f`.
- CP40 is committed locally on `rebuild-from-scratch`; nothing is pushed or
  deployed.
