# CP33 — bounded asynchronous streaming and probe-spike attribution

The native scene now uploads geometry and texture mips on a bounded COPY queue
instead of the graphics queue. Required first-use work still completes before
binding and Present; speculative refinement is deferred until after Present.
The registry remains the only resource authority, and no registry lock is held
across a GPU fence wait.

```powershell
cd reborn
cargo run --release -p victory-reborn -- --render-textured-scene --frames 10000 --grid 128
```

This is a hidden 512x512 generated scene with native HLSL and FG disabled. The
hidden `Present(1)` probe is paced near 30 Hz; its rate is not gameplay FPS.
The development target remains sustained 30 FPS native in representative
gameplay alongside Project 10GB, which this scene cannot establish.

## Implemented path

- Two COPY-queue slots, at most eight items per batch, and bounded staging.
  A batch is submitted only after every target has an exclusive registry claim
  and a retained resource/heap lease.
- Registry claims block publication, descriptors, commands, readers and
  reclamation for the owner until the copy fence has completed and every row
  has been compared against mapped readback. A failed verification poisons the
  transfer path rather than publishing unproven content.
- Mandatory first use waits only for its own copy batch, outside registry locks
  and before draw binding. Speculative uploads use nonblocking `poll()`.
- The current zone's refinement is issued after Present and its graphics fence.
  The next independent zone is prefetched during the current zone. A pair mate
  is excluded until the owner has a fully verified mip chain, so a view can be
  shared without committing a duplicate chain.
- Whole-resource texture barriers are restricted to the copy queue's synchronous
  handoff; draws use the verified mip suffix. Geometry is drawn only after a
  verified upload exists.
- The renderer retains one pipeline, SRV slot, sampler and bounded command
  objects. It does not retain a permanent CPU texture mirror.

## Measurement path

Per-frame walls now separate:

- preparation: transfer poll, registry observation, frame-start DXGI budget
  sample, planner, view withdrawal, checked reclaim, geometry payload, texture
  mip preparation, capacity wait, copy submission, required waits, touch and
  dedup;
- draw: material bind, command recording, queue/fence execution, Present and
  pixel readback;
- post: runtime settle and deferred refinement;
- ledger and probe logging.

The COPY submission records its own materialise, upload-map/memcpy, command
recording and execute/signal walls. A spike line is emitted for any frame at or
above 50 ms or any preparation at or above 25 ms, with every phase and copy
sub-phase and the unaccounted remainder.

Render-thread diagnostic lines are buffered in memory and written once after
the last frame. Synchronous stdout writes from the frame loop are prohibited:
on this machine a redirected-console write can block for tens or hundreds of
milliseconds and masquerade as a streaming or GPU stall. The periodic frame
report also reuses the frame-start DXGI sample instead of issuing a second
driver query inside the measured frame.

## Spike investigation

The uninstrumented 10,000-frame grid128 run measured a 366.413 ms maximum, with
five frames over 50 ms, two over 100 ms and two over 250 ms. That binary did not
record per-frame phase data, so the 366 ms sample cannot be attributed
retroactively.

The first instrumented 10,000-frame run measured an 86.984 ms maximum. The two
long frames were:

- frame 5422: 46.794 ms in `Present`, 0.016 ms preparation, no copy in flight;
- frame 6527: 84.922 ms preparation, 2.061 ms draw, one copy in flight.

A later 18,000-frame phase run (stopped after 9,215 frames once the long stalls
had reproduced) attributed every remaining long stall to diagnostic output:

- frame 4800: 188.110 ms total, 154.776 ms in the periodic log block;
- frame 6431: 80.722 ms total, 76.885 ms unaccounted by all preparation stages,
  exactly the synchronous upload-submission `println!` outside the submit timer;
- frame 6671: 49.698 ms total, 45.913 ms in the same unaccounted upload-log gap.

No measured copy submit, materialise, map/memcpy, capacity wait, required wait,
planner, reclaim, geometry payload, texture preparation or Present call in those
frames was near those values. This identifies the reproduced 45–155 ms stalls as
blocking diagnostic I/O, not streaming or GPU work. The deferred logger removes
those writes from the render-thread frame.

The 46.8 ms Present stall is a separate compositor/vsync outlier of the hidden
probe window. The display was 1920x1080 at 240 Hz while the hidden probe paced
at about 33.3 ms per frame. No display, TDR, power or DWM event was recorded in
the queried interval. This remains probe pacing, not gameplay evidence.

## Uncapped probe and scaling

`--uncapped` changes the native Present call to `Present(0)`, but the hidden
window still measured a 30.633 ms Present average and 30.082 FPS over 300
frames. DWM/compositor pacing therefore remains active on the hidden swap
chain; `Present(0)` alone is not an uncapped measurement here.

`--uncapped --no-present` removes the presentation call entirely for a genuine
CPU/GPU uncapped loop. It is not a presented, displayed or gameplay FPS
measurement. The 18,000-frame grid128 run completed in 30.285 s at 594.357
frames/s. The 1.682 ms average frame decomposed exactly into 0.086 ms CPU
preparation (0.001 ms copy wait), 0.095 ms CPU bind/record/submit, 1.481 ms GPU
fence execution, 0.007 ms readback, 0.002 ms post, 0.005 ms ledger/log and
0.006 ms other. The GPU fence is about 88% of the frame; CPU preparation plus
submission is about 0.18 ms. P50/P95/P99/P99.9 were
1.667/1.868/2.894/3.374 ms; maximum was 8.099 ms and no frame reached 50 ms.
The same 3,384 COPY items and 919,950,176 bytes were verified; there were no
capacity waits or slot backpressure, and seven required waits totalled
10.874 ms (maximum 1.642 ms).

The 3,000-frame grid256 uncapped run measured 568.549 frames/s with a 1.758 ms
frame, 0.159 ms CPU preparation, 0.078 ms CPU bind/record/submit, 1.497 ms GPU
fence, maximum 9.989 ms and no frame at or above 50 ms. The larger mesh therefore
adds CPU preparation and some GPU time without changing the ordering: GPU
fence wait dominates, then presentation when enabled.

Each frame performs a verified center-pixel readback and therefore waits for
its GPU fence before the next frame. No CPU/GPU overlap is claimed, and the
uncapped rate is not an upper bound for an asynchronous production renderer.

## Validation

The final release binary SHA-256 is
`483676EC238CF38273C8C3968FC33A7540EC864375CA8EDC810C5700FBE05C09`.
It passed a 1,500-frame capped grid128 reference, a 300-frame `Present(0)`
probe, an 18,000-frame uncapped grid128 run, a 3,000-frame uncapped grid256
run, and a 300-frame flat regression. All rendered and checked every pixel.
None had a frame at or above 50 ms.

The capped 1,500 reference measured 30.018 FPS: 0.101 ms CPU preparation,
0.138 ms CPU bind/record/submit, 1.711 ms GPU fence, 31.342 ms Present,
0.005 ms readback, 0.003 ms post and 0.006 ms ledger/log. Its maximum was
42.433 ms; P50/P95/P99/P99.9 were
33.331/33.448/34.018/36.968 ms. This is the presentation-wait reference.

The immediately preceding CP33 binary (SHA
`B13F0E3392031BBEE44ECB0B84183771BB1D432E8C01302B11DD681F2ED7D333`)
passed the long capped 18,000-frame grid128 run. Its maximum was 43.486 ms;
P50/P95/P99/P99.9 were 33.328/34.297/34.872/36.216 ms; no frame reached
50 ms. It issued 3,383 COPY batches (3,384 verified items: 376 buffers, 3,008
texture mips; 919,950,176 bytes), with no slot backpressure or capacity waits.
Five required waits totalled 6.313 ms (maximum 1.614 ms). Registry committed
bytes peaked and ended at 9,786,704 logical bytes; 910,163,472 bytes were
reclaimed. The deferred probe log held 1,425 lines (208,785 bytes) and flushed
in 2.824 ms after the last frame. The 1,500-frame run measured max 38.192 ms;
grid256 900 measured max 35.777 ms; flat 300 measured max 36.136 ms.

Workspace tests passed 151 tests with one opt-in hardware test ignored by
default; the opt-in COPY hardware test passed four verified buffer items and
4 MiB. Strict clippy, formatting and ten repeated six-test concurrency runs
passed.

## Scope and limits

One material, RGBA8 point sampling and a single SRV slot are supported. There is
no sparse physical residency, multi-queue overlap claim, general GPU
content-equality proof, multi-material scene, title shader translation or game
launch. Device-wide idle and displayed/FG FPS remain unavailable. The gate stays
fail-closed. No push, deployment, executable replacement or legacy backend
modification is performed.

Source: [scene composition](../apps/victory-reborn/src/scene.rs),
[copy queue](../crates/d3d12/src/transfer.rs),
[texture path](../crates/d3d12/src/scene/texture.rs),
[registry](../crates/memory/src/registry.rs).
