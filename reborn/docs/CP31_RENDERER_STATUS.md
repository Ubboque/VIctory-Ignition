# CP31 — functional integrated native mesh renderer

## Result

Reborn now has a stateful native renderer that composes the unified registry,
bounded streaming planner, actual GPU transfers, shader compilation, vertex
binding, drawing, pixel verification, native Present and FrameLoop settlement.
This replaces the clear-only workload for the new `--render-scene` entry point;
existing opt-in probes remain available. No legacy GPU backend is imported.

```powershell
cd reborn
cargo run --release -p victory-reborn -- --render-scene --frames 900 --grid 128
```

Frames are bounded to 1–18,000; grid size to 8–256. Default execution and default
tests still do not create a GPU device. The application uses a hidden 512x512
swap chain, generated mesh data and native HLSL, with frame generation disabled.
The native shader path is not Xbox shader translation or a game integration.

## Integrated behaviour

- Sixteen scene zones reference eight immutable mesh assets. At grid 128 each
  full mesh has 98,304 vertices and 2,359,296 logical bytes; grid 256 uses
  393,216 vertices and 9,437,184 bytes. These are derived workload dimensions.
- Requested upcoming-zone uses feed `StreamPlanner`; accepted Prefetch decisions
  trigger real uploads before the next zone is drawn. Uploads commit only
  through registry `materialise()` and require full GPU byte readback equality.
- Zone pairs deliberately share a known immutable asset through registry views,
  without a second committed geometry copy. This is explicit asset-identity
  reuse, not automatic GPU content deduplication based on an unverified hash.
- Each draw resolves a generation-checked handle, pins its command lifetime and
  registers a read fence without changing content authority. One real draw
  signal matches the native FrameLoop fence; head-of-flight settlement occurs
  only after that graphics fence completes outside registry locks.
- GPU input is a vertex buffer with a POSITION/COLOR layout, a compiled VS/PS,
  a real graphics pipeline/root signature and draw commands. A copied rendered
  center pixel must match the asset color on every frame. This proves actual
  drawing beyond clear/Present, not full-scene visual correctness.
- Expired strides may become deload candidates after the idle period, while
  active prediction claims still block deload. Reclaimed generations cannot
  inherit old claims/predictions. Views withdraw only after their own references
  and producing fences finish; physical owners then follow claim/finalize.
- One allocator/list, pipeline and bounded upload/verification buffers are
  reused. First previous-frame timing is unavailable and excluded; native
  histories retain at most 256 samples. No policy cap is logged as a timing.
- Unproven in-flight failures quarantine the bounded renderer object capsule
  until process exit, instead of releasing GPU objects as completed work.
  Timeout/device-removal recovery was not hardware-injected in this validation.

Source: [application composition](../apps/victory-reborn/src/scene.rs),
[native backend](../crates/d3d12/src/scene.rs),
[stream policy](../crates/gpu/src/stream.rs),
[registry lifetimes](../crates/memory/src/registry.rs).

## Validation

140 default workspace tests passed: app 2, core 14, d3d12 19, GPU 18, memory 36,
runtime 51. Fmt, whitespace and clippy with `-D warnings` passed. Added tests
cover mesh layout/argument bounds, prediction generation/expiry, read-only
fence authority and reclamation, in-flight view withdrawal, and 24 repeated
2 MiB CPU-backed byte-equality sharing/reclamation cycles. The last test is
CPU-provider evidence, not GPU deduplication or a gameplay memory result.

Four final-release hardware runs passed all rendered-pixel checks:

| Run | Frames | Wall (measured) | Uploads / prefetch uploads | Asset views / withdrawals | Registry backing peak / end |
|---|---:|---:|---:|---:|---:|
| grid128 A | 900 | 29.974 s | 19 / 18 | 19 / 16 | 9 / 6.75 MiB |
| grid128 B | 900 | 29.975 s | 19 / 18 | 19 / 16 | 9 / 6.75 MiB |
| grid256 | 900 | 29.987 s | 19 / 18 | 19 / 16 | 36 / 27 MiB |
| grid128 extended | 3000 | 99.980 s | 63 / 62 | 63 / 60 | 9 / 6.75 MiB |

Registry byte maxima/end values are bookkeeping observations expressed in MiB,
not CPU process commit or total VRAM. Cumulative reclamation is churn, not
simultaneous memory saving. Every run had no rejected native frames/settlements
and no performance-gate evaluations. Complete evidence, hashes, process-memory
samples and coverage limits are in the [machine report](../../memory-investigation/reborn-integrated-scene-cp31.md).

## Remaining Project 10GB work

- Adapt genuine title shader translation/IR into this shader/pipeline boundary;
  no Xbox shader capability is claimed by native HLSL compilation.
- Add index/texture/constant bindings and broader scene/depth/material support.
- Add asynchronous transfer scheduling and multiple safe frames in flight;
  this first renderer deliberately uses one bounded synchronous queue.
- Introduce general GPU content-equality proof under registry generation,
  mutation and fence validation. The D3D12 provider remains fail-closed today.
- Attach real upscaling and Streamline/FSR backends without changing native-frame
  identity, registry ownership or the protected presentation marker interval.
- Expand generated workloads and then authorised full-game scenarios. These
  small-scene runs are not dense-city or long-session Project 10GB proof.

Device-wide idle, actual displayed/FG FPS and the final gate remain unavailable.
No game, push, deploy, rollback replacement or legacy-backend modification.
