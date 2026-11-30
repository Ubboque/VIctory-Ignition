# Reborn CP31 — integrated scene machine and memory report

## Identity, baseline and scenario

Date: 30 November 2026. Directory: `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`.
Branch: `rebuild-from-scratch`. Parent source checkpoint:
`0f6644b459a438207962aaae2947eb950d5cd2e3` (CP30); CP28 remains an ancestor.
The baseline clean-tree identity and 132-test baseline log are preserved in
`D:\VIctory-Reborn-evidence\2026-11-30-integrated-scene\baseline`.
CP30's earlier executable remains at its original external evidence path.

Candidate builds used separate target directories, never an existing executable
or deployed game directory. Final release executable SHA-256:
`6CDEF7F8F41A7668D374D6547235579ADAF4BCC11D3BEF3BE7EFB6D6DC628534`.
At build/run, source was CP30 plus the source files recorded in `inventory.json`,
`source.patch`, `backend-source.rs` and `app-source.rs`; documentation followed
validation. `completed-run-identity.json` records exact build flags/toolchain,
source parent, exe hash and all completed scenarios. No equivalent renderer
exists at the baseline, so no same-workload speedup or saving is claimed.

Machine (measured inventory): Windows 11 Home 10.0.26200; i5-12400F, 6 physical
cores / 12 logical processors; 16,617,616 KiB visible physical RAM; NVIDIA RTX
3060, driver 32.0.16.2101 dated 2026-10-19. Rust/Cargo 1.98.1; optimized release
with debuginfo, existing repository CPU flags retained. Inventory and raw logs
remain outside the repository under:

`D:\VIctory-Reborn-evidence\2026-11-30-integrated-scene\validated\`

Workloads use fresh application instances, a hidden 512x512 two-buffer RGBA8
swap chain, native HLSL compiled once per instance, no game/assets/settings or
application cache-file IO, and no FG/upscaler attachment. Driver cache activity
and driver cold/warm state are unavailable. Geometry grids 128 and 256 contain
2,359,296 and 9,437,184 logical bytes respectively (derived dimensions), with
16 zones sharing 8 immutable assets by explicit identity. Frame counts/arguments
are recorded in the run names and reproducible `run-scene.ps1` runner.

## Ownership, lifetime and allocation coverage

| Allocation / state | Owner and lifetime | Classification / limitation |
|---|---|---|
| One real heap + placed buffer per resident geometry owner | D3D12 BackingProvider; registry materialise through generation-checked reclaim or shutdown | Logical committed bytes measured by bookkeeping; layout heap capacity derived; not OS CPU commit |
| Shared zone views | Registry only; no second geometry backing; dependency-checked withdrawal | Intentional immutable-asset reuse, not automatic content comparison |
| One upload + one verification buffer | Renderer; each bounded to one mesh; reused across transfers, dropped at shutdown | Requested size known; physical driver allocation stacks unavailable |
| One pixel readback buffer | Renderer; 256 logical bytes, reused | Actual physical commitment not inferred from logical size |
| Two 512x512 back buffers and two RTVs | Swap-chain-owned, references/RTV heap held by renderer | Raw pixel capacity derivable; driver allocation overhead not attributed |
| One root signature and graphics pipeline | Renderer; compiled/created once, no per-frame creation or pipeline cache added | Driver-managed memory not attributed |
| One allocator/list, graphics queue and fence | Renderer; reset after producing fence completes | No wait under registry/descriptor/submission locks |
| CPU-generated vertex payload | Upload request scope, dropped after verification | Not retained as a full CPU mirror of GPU geometry |
| Registry/planner/runtime metadata | 16 resource identities, 16 history entries, 256 timing samples; bounded candidates | Counts bounded by scene policy; no allocation stacks |
| Unproven in-flight error capsule | Renderer error path, retained until process exit if completion cannot be proven | Source-traced fail-closed quarantine; hardware fault injection not performed |

Source ownership is traced in [the native backend](../reborn/crates/d3d12/src/scene.rs),
[application](../reborn/apps/victory-reborn/src/scene.rs),
[registry](../reborn/crates/memory/src/registry.rs) and
[stream planner](../reborn/crates/gpu/src/stream.rs). There is no allocation-stack
capture; individual native/driver allocations, churn stacks, allocator reserved
VA and driver caches cannot be attributed from this campaign. Provider free-ID
reuse is not physical heap pooling: physical heaps are released on decommit.

## Measured outcomes and derived bookkeeping

All four final runs exited 0 and verified the rendered center pixel for every
frame: **5,700 checks** across 5,700 native frames. Full GPU payload readback was
verified for every upload. Pixel checks demonstrate a real draw/pipeline/binding
path, not full-frame visual correctness or title shader compatibility.

| Scenario | Registry backing peak / end (bytes) | Cumulative reclaimed (bytes) | Stale handles rejected | Asset views / withdrawals |
|---|---:|---:|---:|---:|
| 900 frames grid128 A | 9,437,184 / 7,077,888 | 37,748,736 | 16 | 19 / 16 |
| 900 frames grid128 B | 9,437,184 / 7,077,888 | 37,748,736 | 16 | 19 / 16 |
| 900 frames grid256 | 37,748,736 / 28,311,552 | 150,994,944 | 16 | 19 / 16 |
| 3000 frames grid128 | 9,437,184 / 7,077,888 | 141,557,760 | 60 | 63 / 60 |

These are observed registry/provider counters, not dedicated GPU allocation
stacks or process commit. Cumulative reclaimed bytes can exceed live backing
many times; they describe repeated lifecycle churn, not simultaneous savings.
End values are an active scene, not an idle/shutdown state. After registry drop,
DXGI is sampled while renderer staging/pipeline/swap-chain objects still live;
no return-to-baseline or leak conclusion is inferred.

Each 900-frame run performed 19 real uploads, 18 initiated by prediction; the
3000-frame run performed 63 uploads, 62 initiated by prediction. Physical mesh
allocation stayed bounded across repeated zone cycles in these runs. This is a
bounded generated-scene observation, not proof about an extended game session.

Separate GPU-buffer sharing attempts were rejected 18 times per 900-frame run
and 62 times in the extended run. These are proof/lifetime guard rejections
(including live view references), not successful GPU content deduplication.
Positive general byte-equality sharing was validated separately by a CPU-backed
unit test: 24 cycles, two 2 MiB committed buffers per cycle, identical changing
payloads, sharing one backing and reclaiming it to zero live committed bytes.
That test does not provide a GPU deduplication saving.

## CPU and GPU memory accounting kept separate

The parent sampled process counters every 1 second (30/30/30/99 samples for the
900 A, 900 B, grid256 and extended runs). The following maxima are **sampled
observations**, not guaranteed lifetime peaks or per-allocation attribution.
DXGI maxima below are from the application's 120-frame periodic logged samples;
they are process-scoped GPU accounting, not total GPU utilisation or CPU RAM.

| Run | Sampled private bytes max | Sampled working set max | Logged DXGI dedicated max | Logged DXGI shared max |
|---|---:|---:|---:|---:|
| grid128 A | 128,212,992 | 97,538,048 | 26,079,232 | 33,234,944 |
| grid128 B | 119,554,048 | 85,327,872 | 26,079,232 | 33,234,944 |
| grid256 | 170,250,240 | 99,545,088 | 54,390,784 | 47,390,720 |
| extended grid128 | 122,347,520 | 86,142,976 | 26,079,232 | 33,234,944 |

The CSVs separately retain virtual bytes, private bytes, working set, kernel
peak-working-set readings and `.NET PeakPagedMemorySize64` readings. No virtual
or paged-memory counter is substituted for private bytes, resident RAM or GPU
shared memory. Total process commit and true dedicated/shared lifetime peaks
were not independently captured. Available RAM/pagefile values are not used as
an artificial working-set trimming target. No trim/allocator setting changed.

## Timing and validation limits

Measured wall durations: 29.974 s (grid128 A), 29.975 s (grid128 B), 29.987 s
(grid256), 99.980 s (extended). These durations include the generated scene and
native Present; shader/device startup is outside the scene loop. Synchronised
Present dominates much of the frame wall. There is no FPS improvement claim.

Derived p99 values from the last 256 valid previous-frame wall samples were
34.389, 33.909, 37.127 and 35.526 ms respectively. Percentiles cover that bounded
history, while `FrameStats::max()` covers all valid recorded previous-frame
samples. The first unavailable previous-frame input and latest not-yet-fed
frame wall are excluded. These are generated renderer pacing, not game stutter.

The final source passed 140 workspace tests (2 app, 14 core, 19 d3d12, 18 GPU,
36 memory, 51 runtime), formatting, clippy `-D warnings` and Git whitespace.
Default tests do not create a GPU device. Hardware runs reported no rejected
native frames or settlements. Gate evaluations stayed 0; unavailable counts
were the native frame counts. Device-wide idle, actual displayed/FG FPS and the
Project 10GB final gate remain unavailable, with no sample or pass invented.

Confidence is high for observed API results, byte/pixel checks, bounded counters
and recorded samples. Generalisation to real game geometry, shaders, streaming,
30-minute dense-city behaviour, physical memory savings, device loss recovery,
corruption-free full rendering or Project 10GB targets is unverified.

## Raw evidence index

All paths below are relative to the external `validated` directory given above.

| Artifact | SHA-256 |
|---|---|
| `scene-900-grid128-a.log` | `108FE067F18FD8449B895E1C175934C33C6F510C101CC8CF2B4492032FECC5DE` |
| `scene-900-grid128-b.log` | `E153E4C2B040CFC876551D768AAE4D05FB16CD8D50AB4FDCD06885C21BC23E0B` |
| `scene-900-grid256.log` | `96810EA2CD3784015DD011E62FBC1B12D1B3A1517E3F2145DF58CD60599CA3A6` |
| `scene-3000-grid128.log` | `E2F02E9EB287EEA4AE57061E9F4F80AAB0DC0D62F7FA1AD0FF35ADB77D7E064E` |

`*-process.csv` and `*.stderr.log` retain raw samples and errors. The stderr logs
were empty for all four final runs. `completed-run-analysis.json` is explicitly
derived from those raw files. `tests.log`, `clippy.log`, `build.log`, inventory,
source snapshots and run identities remain alongside them. Earlier `candidate`
and `candidate-final` artifacts retain development/smoke history and are not
mixed into this final run set. No raw artifact was rewritten to hide a failure.

No game was launched, no legacy backend was modified, no executable was replaced
or deployed and no source/binary was pushed. General shader translation,
textures/materials, asynchronous transfers/multiple flights, full GPU content
proof and real upscaling/FG integration remain the next Project 10GB work.
