# VICTORY-IGNITION REBORN

Architectural rebuild branch for Project 10GB.

Latest: **CP42 boot compatibility** adds checked CRT services required by the
supplied image, narrow legacy-derived API-set resolution, main-image guest TLS
callbacks and live guest submission into the persistent Reborn renderer. The
requested game remains **blocked before entry: 575 unsupported imports across
68 modules**. No game frame, menu or interactive session is claimed. See the
[exact compatibility report](docs/CP42_BOOT_COMPATIBILITY.md) and
[full import ledger](docs/CP42_IMPORTS.csv). Changes are local; CP41 rollback
is preserved and the legacy GPU backend remains separate.

This directory is a **new Rust workspace** inside the existing repository. The
old workspace, reference commit `64f35bdec7c21f9a7b0dc7762299fdf242bc1333`,
tag `baseline-before-through-idle-reclaim`, and the deployed executable are
untouched. Nothing here is deployed or published without explicit approval.

## Primary target

- Sustained 30 FPS native in representative gameplay, alongside Project 10GB.
  Native frames exclude generated frames; standalone Present pacing is not
  evidence that this gameplay target has been met.
- Intel Core i5-12400F, 6P/12T
- NVIDIA RTX 3060 12GB
- 16GB DDR4
- Windows x64, Direct3D 12
- 1080p–1440p with configurable upscaling and optional 2x frame generation

## Crates

| Crate | Owns | Does not own |
|---|---|---|
| `victory-reborn-core` | IDs, state axes, config, hardware profile, telemetry trait | allocations, locks, GPU objects |
| `victory-reborn-memory` | resource registry, demand-driven backing, dirty ranges, pressure and ledger | D3D12 objects, frame presentation |
| `victory-reborn-gpu` | sync/descriptor/residency contracts | global resource truth, speculative allocation |
| `victory-reborn-runtime` | bounded worker budgets, native frame stats, gate evaluator | rendering policy, hidden frame events |
| `victory-reborn` | composition/CLI only | subsystem internals |

See `docs/INTERFACE_CONTRACT.md` before adding subsystems. Build and test with:

```powershell
cd reborn
cargo test --workspace --all-targets
cargo run -p victory-reborn
```

## Current checkpoint: CP33 bounded asynchronous streaming

Reborn now has an opt-in generated-scene application that drives actual mesh
uploads, resource bindings, native shaders, drawing and presentation through
registry-owned GPU geometry. The same loop connects the streaming planner to
real transfers, shares immutable mesh assets through explicit registry views,
retires cold resources with generation checks, and settles native runtime
frames only after their producing fence completes.

```powershell
cd reborn
cargo run --release -p victory-reborn -- --render-textured-scene --frames 1500 --grid 128
```

This uses a hidden 512x512 swap chain and verifies an actual rendered pixel on
every frame. Each 128x128 mesh has 98,304 vertices (2.25 MiB); `--grid 256` uses
393,216 vertices (9 MiB). `--frames` is bounded to 1–18,000 and `--grid` to
8–256. Sixteen zone bindings rotate through eight immutable mesh assets.
No game files or deployed executable are used. Default tests create no device.

Add `--uncapped` to request `Present(0)` and `--no-present` to remove the
presentation call for a CPU/GPU-only uncapped loop. The hidden window remains
compositor-paced even with `Present(0)`; only the no-present path is uncapped.
Neither is a displayed/gameplay FPS measurement. `scene_frame_breakdown`
separates CPU preparation, copy waits, CPU bind/record/submit, GPU fence
execution, Present, readback and post-frame work.

The renderer retains one pipeline and bounded staging/readback buffers across
frames. Native HLSL is compiled once per renderer instance; it is not Xbox
shader translation. Current bindings are full-size, zero-offset vertex buffers.
RGBA8 textures now have registry-owned shape and initialized-mip metadata,
real per-mip uploads/readback, generation-checked SRVs and point sampling.
Textures refine from coarse to fine while sharing known immutable assets.
The complete mip chain is physically allocated; progressive initialization
does not imply sparse physical residency. CP33 moves uploads to a two-slot COPY
queue with eight-item batches, verified readback, required first-use waits only,
post-Present refinement and next-zone prefetch. `--render-scene` retains the
flat-render regression path.

Frame-loop diagnostics are buffered and written after the last frame: a
synchronous redirected-console write was measured blocking for 45–155 ms and
was masquerading as scene work in the spike data. Asset views reuse a known
immutable asset; general GPU content deduplication still requires proof and is
not claimed as a saving. Frame generation remains unattached, and unavailable
measurements do not produce a passing gate.

See [the CP33 runtime status](docs/CP33_ASYNC_STATUS.md) and
[the machine/evidence report](../memory-investigation/reborn-cp33.md)
for validation, exact workload scope and outstanding Project 10GB work.

## Current checkpoint: CP34 native stress and shader library

`--stress-benchmark` drives a generated multi-object scene through the existing
registry, backing provider, COPY queue, graphics queue and swap chain. It
supports native `--width`/`--height`, actual depth, opaque/transparent draws,
progressive mips, bounded scratch reclamation, GPU timestamps and deterministic
centre-pixel/coverage verification. `--shader-count` adds a generated HLSL
library (up to 26,000 unique variants) with cold, warm and bounded asynchronous
compile scenarios. All 26,000 variants and pipelines were compiled, bound and
executed over the measured runs.

The 1080p Extreme baseline measured 258.033 FPS (3.875 ms); adding 26,000 warm
pipelines measured 207.519 FPS (4.819 ms), with peak OS private commit
3,357,351,936 B and peak dedicated VRAM 249,171,968 B. The GPU timestamp stayed
near 0.45 ms, so this synthetic path is CPU-bound. The hidden-window Present
path is DWM-paced near 30 Hz; 60 FPS output and frame generation are not
claimed. See [CP34](docs/CP34_STRESS_BENCHMARK.md) and
[the memory report](../memory-investigation/reborn-cp34.md).

## Current checkpoint: CP40 cached execution and first integrated boot

CP40 turns the validated pieces into one executable path. The CPU has a bounded
decoded basic-block cache with code-generation invalidation, flags and a wider
integer/SSE subset; the original interpreter remains the differential
reference. On the identical two-million-instruction loop, the release benchmark
measured **129.8–141.1M instructions/s block-cache** versus **9.4–9.6M/s
reference** across repeated CP40 release runs. The 50M and 100M engineering targets are met; the 250M stretch
target is not. This is a generated-loop result, not title performance.

`--integrated-boot` is the production-shaped boot path. It validates and loads
the generated authorised PE fixture, executes its entry through the cached CPU,
resolves HLE imports, receives two guest-authored graphics commands, and drives
one persistent D3D12 device/queue/swapchain/renderer/registry/transfer session
through upload, draw, native readback and sustained presentation. It reaches
**Level 5 (first application-generated frame presented) with the fixture** and
explicitly reports `game_boot=false`. No title binary is present or authorised,
so Level 6+ is not claimed.

The integrated 1280x720 fixture run measured 30.2 FPS over 120 frames, P50
33.330 ms, P99 33.977 ms, 389 MB committed, 33.7 MB dedicated VRAM and 302 MB
shared GPU memory. Geometry, indices and texture bytes are read from the guest
image and uploaded through the persistent session; the first frame used 16,320
non-black guest-sourced pixels. Frames after the first replay the guest draw
set;
the run is not a game loop. See [CP40 integration](docs/CP40_INTEGRATION.md),
[execution backend](docs/EXECUTION_BACKEND.md) and the
[legacy reuse audit](docs/LEGACY_REUSE_AUDIT.md).

CP39 remains a local rollback point at `d5e31480`. CP38 remains available as
`cp38-checkpoint` at `56f9ea6f`.

## CP41 standalone application launch

`victory-reborn.exe --launch <application.exe> --authorised-sha256 <digest>`
is the standalone host interface: it verifies the exact image digest, reviews
every import against Reborn's symbolic runtime, loads the PE through Reborn's
loader, initialises the runtime, creates one persistent D3D12
renderer/registry/transfer session, and executes the entry through the cached
CPU backend. Missing imports, unsupported instructions and unavailable title
graphics/assets are reported individually; no generated fixture is substituted
for the requested path, and no DRM or licensing check is bypassed.

The launch path does not yet implement the legacy title companion-DLL loader,
D3D12.X command/asset translation, guest TLS callback execution or the full
AVX/SSE4 instruction surface, so it reports `frame_presented=false` rather than
claiming a title frame. See [the launch interface](docs/LAUNCH_INTERFACE.md).

## Runtime integration fixture

`--runtime-smoke` drives a guarded runtime path rather than the stress-only
scene: a bounded guest-memory command ingress, registry-owned resources,
verified COPY mip uploads, a fail-closed readiness gate, native depth and swap
chain, synthetic controller/menu state, a silent audio boundary, a generated
environment transition, fence-safe retired-texture reclamation and per-frame
marker/coverage readback. It explicitly prints
`runtime_claim=not-title-not-gameplay` and the unimplemented title interfaces.

On this machine, the final 3,000 presented 1080p frames measured 29.709 FPS
(33.655 ms average, 34.264 ms P99, 41.416 ms max, **two frames over 40 ms**,
zero over 50 ms); a 512-object dense run and a 2560x1440 run held the hidden-DWM
30 Hz cap. The earlier zero-over-40 claim is corrected here. The fixture uses about 398 MB of OS commit and
62 MB of dedicated VRAM at 1080p. These are fixture numbers, not title gameplay,
and the hidden Present path cannot establish displayed 60 FPS or frame
generation. See [runtime status](docs/RUNTIME_INTEGRATION_STATUS.md).

## Title adapter boundary

`--title-adapter-smoke` validates the generated title-adapter path: checked
guest reads, native RGBA8/BC1/BC3/BC7/D32 formats, DXBC container probing, actual
console-to-host DXIL translation through the pure `victory-shader` library,
typed command batches/barriers, generation-bearing title identity, verified
COPY uploads, three native Reborn draws (including a separately bound BC1
texture), native XInput
and winmm probes, and fence-safe destruction of the index buffer. It uses only
generated resources, does not link the legacy GPU/game backend, and does not
launch any title.

`--execution-smoke` runs a self-authored PE32+ program through the safe x86-64
interpreter: 62 guest instructions, seven IAT HLE traps, two guest threads,
stack memory writes, two guest graphics records, native GPU readbacks and an
exit status of 42. The two guest-selected texture slots produce distinct
whole-frame fingerprints with identical tint. A separate console fixture
executes `clzero`, `rdpid` and `rdpru` through the decoder adapted from the
legacy loader. It does not launch a title; see
[the execution backend](docs/EXECUTION_BACKEND.md) and the
[legacy reuse audit](docs/LEGACY_REUSE_AUDIT.md).

`--execution-bench` now runs both backends on the self-authored
two-million-instruction loop. Repeated CP40 release runs measured **9.36–9.63M/s**
for the interpreted reference and **129.76–141.10M/s** for the cached block backend,
with 999,998 cache hits and 3 misses. The interpreter is retained as the
differential correctness path; the block backend is the integrated boot CPU.
This is a generated-loop probe, not title or gameplay performance, and the
250M/s stretch target is not claimed.

The adapter still needs the authorised D3D12.X capture, title PSO/root-signature
consumption of translated DXIL, BC3/BC7/array/depth/detiling formats, title
loader/menu integration and title audio/controller wiring. The
generated-executable execution backend exists, but title compatibility is not
claimed. See [the adapter architecture](docs/TITLE_ADAPTER_ARCHITECTURE.md),
[execution backend](docs/EXECUTION_BACKEND.md) and [runtime
status](docs/RUNTIME_INTEGRATION_STATUS.md).
