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

## Current checkpoint: CP32 textured native renderer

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

The renderer retains one pipeline and bounded staging/readback buffers across
frames. Native HLSL is compiled once per renderer instance; it is not Xbox
shader translation. Current bindings are full-size, zero-offset vertex buffers.
RGBA8 textures now have registry-owned shape and initialized-mip metadata,
real per-mip uploads/readback, generation-checked SRVs and point sampling.
Textures refine from coarse to fine while sharing known immutable assets.
The complete mip chain is physically allocated; progressive initialization
does not imply sparse physical residency. Transfers remain synchronous.
`--render-scene` retains the flat-render regression path.

Asset views reuse a known immutable asset; general GPU content deduplication
still requires proof and is not claimed as a saving. Frame generation remains
unattached, and unavailable measurements do not produce a passing gate.

See [the CP32 runtime status](docs/CP32_TEXTURE_STATUS.md) and
[the machine/evidence report](../memory-investigation/reborn-textures-cp32.md)
for validation, exact workload scope and outstanding Project 10GB work.
