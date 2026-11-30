# Reborn CP32 — integrated texture machine and memory report

## Identity and baseline

30 November 2026. Repository `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`,
branch `rebuild-from-scratch`, parent CP31
`e08a05b9d7947bf97fb5c9f063b41bc5677da8e2`. CP28–31 remain ancestors.
The clean baseline identity and 140-test log were preserved before source
changes in `D:\VIctory-Reborn-evidence\2026-11-30-textures-cp32\baseline`.

Final candidate artifacts are outside source at:

`D:\VIctory-Reborn-evidence\2026-11-30-textures-cp32\candidate-1`

The release build used its own external target directory. Executable SHA-256:
`7D257843F0FD76053BB8DE00AE71CDEFC2A1BC90B7B513F41EA97D1FC8958A94`.
Source identity is the parent plus `inventory.json`, `source.patch` and three
new-file snapshots; documentation followed validation. Prior binaries were
preserved. Rust/Cargo 1.98.1, optimized release with debuginfo and the existing
`target-cpu=alderlake` flags. Inventory records settings, source paths and machine.

Measured machine inventory: Windows 11 Home 10.0.26200, i5-12400F (6 physical,
12 logical processors), 16,617,616 KiB visible RAM, RTX 3060, driver
32.0.16.2101 dated 2026-10-19. No cache/allocator/trim settings changed. Driver
cache state is unverified; allocation stacks are unavailable.

## Scenario and ownership

Fresh standalone instances use a hidden 512x512 swap chain, native HLSL, no
FG/upscaler and generated geometry/materials. Grid128 is 98,304 vertices,
2,359,296 logical bytes per mesh (derived). Sixteen zones share eight immutable
asset identities. Each texture has eight RGBA8 mips from 128x128 to 1x1,
87,380 tightly packed logical bytes (derived). Zone changes occur every 24
frames, with prediction in the last three frames. This is not gameplay.

| Owner / allocation | Lifetime and release | Accounting limit |
|---|---|---|
| Registry typed texture identity and mip mask | Declaration through generation-checked reclaim; mask resets on reclaim | Metadata, not physical residency |
| Provider placed texture + default heap | Materialise to checked finalize-reclaim or registry shutdown | Full chain allocated; observed device layout 131,072 bytes per texture, distinct from logical bytes |
| Geometry backing | Same registry/provider ownership as CP31 | Logical bytes distinct from aligned heap capacity |
| Explicit asset views | Dependency-checked withdrawal; owner view ref pins backing | No second backing; known identity reuse, not general content proof |
| Generated packed mip/vertex payload | Upload request only, dropped after GPU readback proof | No permanent CPU mirror |
| Upload + verification buffers | Renderer lifetime, reused, bounded to max(mesh bytes, 1 MiB) each | Requested capacity known; driver overhead not attributed |
| One SRV slot + sampler slot | Renderer lifetime; generation publication pinned until producing draw fence | Reused, no per-frame descriptor heap |
| Pipeline/root signature/allocator/list/queue | Once per renderer instance, reused | One synchronous graphics queue; no async overlap claimed |
| Pixel readback/RTVs/back buffers | Renderer/swap-chain lifetime | Center-pixel proof only, no full-image correctness claim |
| Registry/planner/runtime histories | Bounded identities/candidates and 256 timing samples | Source-traced; no allocation stacks |
| Unproven in-flight failure capsule | Retained until process exit | Fail-closed safety; device-loss/timeout not hardware-injected |

Source: [texture boundary](../reborn/crates/d3d12/src/scene/texture.rs),
[provider](../reborn/crates/d3d12/src/backing.rs),
[registry](../reborn/crates/memory/src/registry.rs),
[composition](../reborn/apps/victory-reborn/src/scene.rs).
Provider ID reuse is not physical heap pooling. Heaps are dropped on decommit.
No per-allocation driver/CPU stack attribution is available.

## Validation and interpretation

145 workspace tests passed: app 3, core 15, d3d12 19, GPU 18, memory 39,
runtime 51. Formatting, strict clippy and whitespace passed. Ten repeated
concurrency-filter runs passed. Tests cover atomic typed materialisation,
shape-mismatch rejection, mip publication after producing fences, shared-view
readiness, generation reset, generated asset identity and previous contracts.
Default tests do not create a device.

The rebuilt release passed a 12-frame textured smoke (all eight mips), a
30-frame flat-render regression, and a 1,500-frame grid128 textured run.
Every upload compared all packed texel rows after the producing fence, and
every frame checked a sampled/material-tinted center pixel. The 1,500-frame
run measured 256 mip uploads, 32 geometry uploads (31 prediction initiated),
31 geometry views and 31 texture views, 28 withdrawals of each type, 56 stale
handle rejections and 68,506,928 cumulative reclaimed logical bytes.
Registry peak/end were 9,786,704 / 9,786,704 bytes, wall 49.992 seconds.

The sustained 10,000-frame grid128 run also completed successfully: 10,000
pixel checks, 1,672 verified mip uploads, 209 geometry uploads (208 predicted),
208 geometry and 208 texture views, 205 withdrawals of each type, 410 stale
handle rejections, 501,568,580 cumulative reclaimed logical bytes, and
333.337 seconds measured wall time. Registry peak/end again remained
9,786,704 / 9,786,704 bytes; aligned provider heap capacity at end was
9,961,472 bytes (derived from device layouts). There were zero rejected native
frames or settlements; all 10,000 gate observations remained unavailable.
Both textured runs had empty stderr logs. The longer run's last-256 wall
p99/p999 were 35.307/36.052 ms; cumulative observed max was 46.292 ms.

These registry counts measure logical live bytes and cumulative lifecycle
churn, not process committed RAM or total VRAM. Full texture chains are
physically allocated even while only coarse mips are initialized. No sparse
residency or general GPU content-deduplication saving is claimed.

Native wall histories cover the last 256 valid previous-frame samples;
cumulative max covers all valid recorded samples. First unavailable and latest
not-yet-fed frame walls are excluded. Synchronised Present contributes to wall
time. These timings cannot establish 30 FPS native in representative gameplay.

Process samples retain private bytes, working set, virtual bytes and
PeakPagedMemorySize64 separately. They do not supply per-allocation attribution
or guarantee lifetime peaks. Periodic DXGI current-usage readings are
process-scoped GPU accounting, distinct from CPU RAM, heap layout and adapter
capacity. Post-registry readings still include renderer/swap-chain objects;
no return-to-baseline or leak conclusion is inferred.

| Run | Process samples | Sampled private bytes max | Sampled working set max | Logged DXGI local / shared max |
|---|---:|---:|---:|---:|
| 1,500 frames | 50 | 123,453,440 | 85,757,952 | 26,669,056 / 33,234,944 |
| 10,000 frames | 329 | 122,052,608 | 88,436,736 | 26,669,056 / 33,234,944 |

These maxima are derived from raw sampled measurements, not guaranteed lifetime
peaks. The runs have different durations and endpoint scene states; the table
does not claim a memory/performance improvement or leak-free gameplay.

Confidence is high for observed byte/pixel equality, lifecycle counters and
sampled values. Generalisation to title shaders, full scene correctness, dense
city gameplay, long sessions and Project 10GB is unverified. Device-wide idle,
displayed/FG FPS and the final gate remain unavailable. No performance pass is
inferred from zero gate evaluations or absent measurements.

## Evidence index

`inventory.json`, `source.patch` and new-file snapshots preserve build identity.
`tests.log`, `clippy.log`, `concurrency.log`, `build.log` preserve validation.
`texture-smoke-12.log`, `flat-regression-30.log`, `textures-1500.log` and
`textures-10000.log` retain raw hardware output; matching `*-process.csv` and
stderr logs preserve raw process observations and failures. Completed-run
analysis records derived maxima and hashes separately, without rewriting logs.

Raw 1,500-frame log SHA-256:
`4071306917A5E4448414BD8BEC93674C7B7447383EBABC2E320E36AD73212803`.
Raw 10,000-frame log SHA-256:
`069EF70B2C0658C15E2BF739EA09F777FA0448865A505F921D153B16EA4121E9`.

No game launch, push, deploy, legacy change or existing executable replacement.
The main objective remains Project 10GB with sustained 30 native gameplay FPS.
Asynchronous bounded transfers, broader scenes/materials, genuine shader
translation/title integration and real presentation/FG backends remain open.
