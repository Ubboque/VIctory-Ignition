# VICTORY-IGNITION REBORN

Architectural rebuild branch for Project 10GB.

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

## Current checkpoint: CP39 legacy compatibility integration

CP39 audits the legacy loader/HLE for reusable compatibility code instead of
rebuilding every interface blindly. The portable pieces reused are the pure
console-only Zen 2 instruction decoder (`console_insn_decode.rs`) and the pure
title manifest metadata parser (`victory-hle/runtime.rs`). Both live under
`crates/loader/src/legacy_compat/` with provenance comments. The legacy native
loader (`LoadLibrary`/host execution), TLS rewriting, raw-pointer HLE registry
and GPU backend are deliberately not linked.

The interpreter now runs console-only instructions (`clzero`, `rdpid`, `rdpru`
and related forms), supports a bounded `inc`/`dec`/`cmp`/`test`/`jmp`/`je`/`jne`
zero-flag path, fetches instructions with one bounded region lookup, and keeps
all guest memory and GPU ownership behind Reborn's existing boundaries. A
generated console fixture validates the decoder; the main generated PE32+
fixture now runs 62 instructions, two guest threads, seven symbolic HLE calls
and two guest-selected texture slots. CP38 remains available as the
`cp38-checkpoint` rollback point.

The legacy audit and measured interpreter limits are documented in
[LEGACY_REUSE_AUDIT.md](docs/LEGACY_REUSE_AUDIT.md). In short, release throughput
was 15.7–16.1M instructions/s on a self-authored two-million-instruction loop;
that is a correctness harness, not sustained title performance.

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

`--execution-bench` measures the self-authored two-million-instruction loop. The
release build measured 15,659,818 instructions/s (63.86 ns/instruction) on this
machine; a repeat run measured 16,136,513, so use the observed 15.7–16.1M
range. That is a CPU-backend probe, not title or gameplay performance; at
30 Hz it leaves room for roughly 522,000–538,000 guest instructions per frame,
so the interpreter remains a correctness path rather than a
sustained-performance solution.

The adapter still needs the authorised D3D12.X capture, title PSO/root-signature
consumption of translated DXIL, BC3/BC7/array/depth/detiling formats, title
loader/menu integration and title audio/controller wiring. The
generated-executable execution backend exists, but title compatibility is not
claimed. See [the adapter architecture](docs/TITLE_ADAPTER_ARCHITECTURE.md),
[execution backend](docs/EXECUTION_BACKEND.md) and [runtime
status](docs/RUNTIME_INTEGRATION_STATUS.md).
