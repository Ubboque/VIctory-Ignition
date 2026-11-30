# Reborn CP33 — asynchronous streaming machine and spike report

## Identity and baseline

30 November 2026. Repository `D:\VIctory-NVIDIA-main\VIctory-NVIDIA-main`,
branch `rebuild-from-scratch`. Parent checkpoint CP32
`a14dd8a052180e84c4d1dd74b3906d92b6ad2b91` (short `a14dd8a0`). The CP33
working tree adds the bounded COPY-queue stream path and phase measurement; the
checkpoint is committed only after the final validation below.

Machine: Windows 11 Home 10.0.26200, i5-12400F, RTX 3060, 16 GB visible RAM.
Display: 1920x1080 at 240 Hz, power scheme “Acer”. Runtime: Rust/Cargo 1.98.1.
The scene uses a hidden 512x512 flip-discard swap chain with native HLSL, no
upscaler/FG and `Present(1)` probe pacing. It is not a game launch. The hidden
probe paced at about 33.3 ms (30 Hz); this is not displayed or gameplay FPS.

Final source identity and binary hash are recorded in the local Git commit.
The final release executable SHA-256 is
`483676EC238CF38273C8C3968FC33A7540EC864375CA8EDC810C5700FBE05C09`.
It adds the opt-in uncapped diagnostic path. Raw evidence stays outside source
under `D:\VIctory-Reborn-evidence\2026-11-30-async-cp33\cp33-uncapped` for
that binary. The long capped 18,000-frame reference was produced by the
immediately preceding binary
`B13F0E3392031BBEE44ECB0B84183771BB1D432E8C01302B11DD681F2ED7D333`
under `cp33-deferred-final`; its default path is unchanged by the opt-in flags.
The partial phase run that reproduced the logging stalls is under
`cp33-phases`; it was intentionally stopped at 9,215 frames after the stalls
appeared and is not counted as a passing validation run.

## Scenario and ownership

Grid128 is 98,304 vertices and 2,359,296 logical bytes per immutable mesh;
grid256 is 393,216 vertices and 9,437,184 bytes. Sixteen zone bindings rotate
through eight mesh identities and eight RGBA8 textures (128x128, eight mips,
87,380 logical bytes each). Zone changes occur every 24 frames; prediction is
observed in the last three frames.

| Owner / allocation | Lifetime and release | Accounting limit |
|---|---|---|
| Registry identity, authority, mip mask, claims | Declaration through generation-checked reclaim | Metadata, not physical residency |
| Provider geometry/texture resource + heap | Materialise to checked finalize-reclaim or shutdown | Logical bytes differ from aligned heap capacity |
| COPY queue, two slots, staging each | TransferQueue lifetime; slot reset only after its COPY fence | Bounded staging capacity; driver overhead unattributed |
| COPY command allocator/list/readback | Per-slot, reused after completion | No graphics/compute queue drain |
| Generated mesh/mip payload | Transfer request only; dropped after row-by-row readback proof | No permanent CPU mirror |
| Graphics allocator/list, pipeline, SRV/sampler | Renderer lifetime, reused | One material/SRV slot |
| Pixel readback/RTV/back buffers | Swap-chain/renderer lifetime | Center-pixel proof only |
| Deferred diagnostic String | Run lifetime, flushed after last frame | Probe output, not renderer content |

## Measurement path

Every frame records poll, registry observation, frame-start DXGI budget sample,
planner, withdrawal, reclaim, geometry payload, texture preparation, capacity
wait, submission, required waits, touch, dedup, native frame open, bind, record,
execute, Present, pixel readback, post, ledger and deferred-log formatting. COPY
submission separately records materialise/lease, upload-map+memcpy, command
recording and execute/signal. Spike lines report every phase, the COPY subphase,
and the unaccounted remainder.

Render-thread stdout is buffered in memory and flushed after the last frame.
The periodic report reuses the frame-start DXGI sample rather than querying the
driver a second time. This prevents redirected-console I/O from entering the
measured frame.

## Spike attribution

| Run | Frames | Max wall | Long-frame observations |
|---|---:|---:|---|
| Uninstrumented grid128 | 10,000 | 366.413 ms | 5 > 50, 2 > 100, 2 > 250 ms; no phase data |
| First instrumented grid128 | 10,000 | 86.984 ms | frame 5422 Present 46.794 ms; frame 6527 prep 84.922 ms |
| Phase run, before deferred log | 9,215 (stopped) | 188.110 ms | 154.776 ms periodic log; 76.885 and 45.913 ms unaccounted upload-log prep |
| Clean capped grid128 (b13f0e) | 18,000 | 43.486 ms | 0 > 50 ms, 0 slow-prep; p50 33.328, p95 34.297, p99 34.872, p999 36.216 ms |
| Capped reference (4836) | 1,500 | 42.433 ms | 0 > 50; Present 31.342 ms, GPU 1.711 ms |
| `Present(0)` (4836) | 300 | 33.770 ms | 30.082 FPS; Present 30.633 ms; still compositor-paced |
| Uncapped no-present grid128 | 18,000 | 8.099 ms | 594.357 FPS; frame 1.682 ms; 0 > 50 |
| Uncapped no-present grid256 | 3,000 | 9.989 ms | 568.549 FPS; frame 1.758 ms; 0 > 50 |

The 366 ms sample cannot be attributed retroactively because its binary had no
phase instrumentation. The reproduced long stalls were synchronous diagnostic
I/O, not measured preparation, COPY submission, waits, materialise/memcpy,
texture preparation or Present. The deferred logger removes those writes from
the measured frame. The separate 46.8 ms Present stall is a hidden-probe
compositor outlier; no display/TDR/power/DWM event was recorded.

## Uncapped probe

`Present(0)` did not uncap the hidden swap chain: 300 frames ran at 30.082 FPS
with a 30.633 ms Present average. `--no-present` removes the presentation call
for a CPU/GPU-only loop. The 18,000-frame uncapped grid128 run completed in
30.285 s at 594.357 frames/s. Its 1.682 ms average frame was 0.086 ms CPU
preparation (0.001 ms copy wait), 0.095 ms CPU bind/record/submit, 1.481 ms GPU
fence, 0.007 ms readback, 0.002 ms post, 0.005 ms ledger/log and 0.006 ms
other. P50/P95/P99/P99.9 were 1.667/1.868/2.894/3.374 ms; maximum 8.099 ms; no
frame reached 50 ms. The 3,000-frame grid256 run measured 568.549 frames/s,
1.758 ms average, 0.159 ms CPU preparation, 0.078 ms record/submit, 1.497 ms
GPU and 9.989 ms maximum. Per-frame pixel verification forces a GPU fence wait;
no CPU/GPU overlap or presented-FPS claim is made.

## Validation

The final 4836 binary passed a 1,500-frame capped grid128 reference, a
300-frame `Present(0)` probe, an 18,000-frame uncapped grid128 run, a
3,000-frame uncapped grid256 run and a 300-frame flat regression. All exited 0
and checked every rendered pixel; none recorded a frame at or above 50 ms. The
capped reference measured max 42.433 ms, 30.018 FPS, 0.101 ms CPU preparation,
0.138 ms record/submit, 1.711 ms GPU, 31.342 ms Present and maximum 42.433 ms.

Workspace validation: 151 tests passed and one opt-in hardware test was ignored
by default (app 4, core 15, d3d12 20, GPU 18, memory 43, runtime 51). Strict
clippy and formatting passed. Ten repeated concurrency-filter runs passed six
concurrency tests each. The opt-in COPY queue hardware test passed four buffer
items and 4 MiB, peak in-flight two, one backpressure event and 4.26 ms total
required wait. Default tests created no device.

The long capped 18,000-frame reference from b13f0e issued 3,383 COPY batches and
verified 3,384 items (376 buffers, 3,008 texture mips; 919,950,176 bytes). Peak
in-flight was one batch; there were no slot backpressure or capacity waits.
Five required waits totalled 6.313 ms (max 1.614 ms). Seven refinements were
deferred and submitted; five fallback waits occurred. Shared texture views were
created 375 times and withdrawn 372 times; 744 stale handles were rejected and
374 content-dedup attempts were rejected without proof. Reclaimed bytes were
910,163,472; registry committed bytes peaked and ended at 9,786,704. The
deferred probe log contained 1,425 lines (208,785 bytes) and flushed in 2.824 ms
after the last frame.

The 1,500-frame reference measured max 38.192 ms, 287 batches/288 items (32
buffers, 256 texture mips; 78,293,632 bytes), seven required waits totalling
9.782 ms and peak registry committed 9,786,704. The grid256 900 run measured max
35.777 ms, 178 batches/179 items (19 buffers, 160 texture mips; 181,054,096
bytes), peak queued 9,437,188 bytes, seven required waits totalling 8.880 ms,
peak registry committed 38,098,256 and end 28,661,072. The flat 300 run measured
max 36.136 ms, seven uploads and peak/end registry 9,437,184.

Workspace validation: 151 tests passed and one opt-in hardware test was ignored
by default (app 4, core 15, d3d12 20, GPU 18, memory 43, runtime 51). Strict
clippy and formatting passed. Ten repeated concurrency-filter runs passed six
concurrency tests each. The opt-in COPY queue hardware test passed four buffer
items and 4 MiB, peak in-flight two, one backpressure event and 4.26 ms total
required wait. Default tests created no device.

Limits: the measured maximum is hidden-probe wall time, not a frame-time
histogram of gameplay; the probe's `Present(1)` pace is about 30 Hz. No
device-wide idle, displayed/FG FPS, title shader translation or gameplay claim
is made. The final gate remains unavailable.

## Limits

No gameplay FPS, device-wide idle, displayed/FG frames, multi-material scene,
sparse residency, general GPU content-equality proof, title shader translation
or game launch is claimed. The gate remains fail-closed.
