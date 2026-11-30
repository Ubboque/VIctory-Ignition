# Runtime integration status — guarded fixture and missing title boundary

This checkpoint moves Reborn from a standalone stress renderer to a guarded
runtime **harness**. It is not a playable build and does not claim the expected
title experience. No title executable, title data, leaked asset or unauthorised
content was launched or read.

The fixture exercises the real Reborn paths that a future authorised runtime
adapter must use:

- `UnifiedRegistry` with `D3dBackingProvider` as the only resource authority;
- verified COPY-queue uploads with readback before publication;
- a fail-closed readiness gate for shader/pipeline, geometry, texture and audio;
- guest-memory reads through a bounds-checked map;
- native swap-chain sizing and depth at 1920x1080 and 2560x1440;
- graphics/COPY fence ordering and fence-safe retirement of a replaced texture;
- synthetic controller/menu state and a silent audio submission boundary;
- per-frame verification-marker, non-black and colour-diversity readback;
- full-frame pacing, P99/P99.9/max frame time, OS memory and DXGI memory.

## Interface audit

| Interface | State in this checkpoint | Evidence / limitation |
|---|---|---|
| Guest memory | Implemented as a portable `GuestMemory` trait and bounded `GuestMemoryMap`; fixture validates a 16-byte command ingress | Synthetic mapping only; the title's authorised memory mapping is absent |
| Graphics command translation | Typed create/upload/barrier/draw-batch/destroy/present stream; actual console shader translation through pure `victory-shader` | The real D3D12.X capture/PSO/root/copy/compute/indirect adapter is not wired; the legacy GPU backend was not modified |
| Resource create/destroy | Registry declarations, verified buffers/textures, texture retirement and reclaim | Tests cover retirement; real title resource lifetimes remain unimplemented |
| Descriptors/bindless | Two fixed SRV slots used by the stress path | No bindless/tiered descriptor heap for a title material system |
| Shader translation/pipelines | Generated HLSL for the runtime pipeline; synthetic console VS translated to 1,276 B host DXIL; PC-only DXBC rejected | Emitted title DXIL is not yet consumed by a PSO/root-signature builder; no asynchronous title pipeline promotion |
| Texture/geometry upload | COPY queue, complete mip chains, readback verification, progressive preload; native RGBA8 and BC1 typed textures | Only generated fixtures; BC3/BC7, array/cube, depth, planar and detiling remain absent |
| Sync/queue ordering | Graphics + COPY queues, per-resource claims, fence completion before publication/retirement | No separate compute queue; no title synchronization topology |
| Swap chain | Native 1920x1080 and 2560x1440 targets with D32 depth | Hidden-window DWM limits the presented path to about 30 Hz |
| Audio | `AudioSink` boundary, synthetic runtime sink, native winmm `WaveOutAudioSink` (opens device, one silent frame in adapter smoke) | Runtime harness still uses the silent sink; no title mixer, clock sync or title audio |
| Controller | `ControllerSource` boundary, synthetic controller, native XInput boundary | Slot 0 reported a zero-state device; no button-mapping validation, title action mapping or HID/PS5 support |
| Readiness | Required/pending/ready/failed/retired set; fixture refuses to draw on a missing requirement | Tests cover failure, speculative resources and retirement |
| Frame generation | **Unavailable** | No paired motion vectors, depth, colour or presentation history; no Streamline/FSR integration |
| Menus/loading UI | **Unavailable** | The fixture only reports menu state and a readiness gate; it does not draw UI |
| Character/vehicle/environment content | **Unavailable** | Generated grids/cubes and a second generated environment variant only |
| Water/reflections/shadows/lighting | **Unavailable** | The stress shader has bounded approximations, not title render passes |
| Interiors/outdoor streaming | **Unavailable** | The "transition" swaps a generated mesh/texture set; it is not an interior |
| Motion vectors/temporal history | **Unavailable** | Required before frame generation or temporal upscaling can be claimed |

## Dependency order now implemented

1. Bounds-checked guest command read.
2. Registry declaration and ownership.
3. Verified COPY upload and readback publication.
4. Readiness requirement and fail-closed gate.
5. Graphics command recording, native depth/viewport, Present.
6. Retirement after the old environment's last fenced draw.
7. Pacing and memory observation.

A missing required resource increments the gate and keeps predictive COPY work
moving; the renderer is not called with a partial resource. The gate is never
bypassed to preserve a measured frame rate.

## Validation results

All rows are the synthetic fixture, not title gameplay. Full-frame wall includes
readback and Present when enabled. Warm-up is none; each row starts after
verified asset upload and readiness.

| Workload | Frames | Presented FPS | Avg ms | P99 ms | P99.9 ms | Max ms | >40 ms | >50 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1080p, 128 objects, 30 Hz | 3,000 | 29.709 | 33.655 | 34.264 | 39.830 | 41.416 | 2 | 0 |
| 1080p, 512 objects, 30 Hz | 1,200 | 29.708 | 33.655 | 34.230 | 35.959 | 39.459 | 0 | 0 |
| 1440p, 256 objects, 30 Hz | 1,200 | 29.716 | 33.647 | 34.192 | 34.868 | 35.299 | 0 | 0 |
| 1080p, 512 objects, uncapped no-present | 1,000 | 523.756 | 1.909 | 2.566 | 3.497 | 3.497 | 0 | 0 |

Every run had `gate_blocked_frames=0`, `first_frame=verified`,
`readback_each_frame=true`, `transition=generated-variant`, and a successful
texture retirement (`5,460 B`) after the environment change. The 30 Hz rows are
limited by the hidden-window DWM Present path, not by a confirmed 30 Hz GPU
limit. The uncapped row is a no-present throughput fixture; it is not a
displayed FPS result.

### Memory

| Workload | OS peak commit | OS peak WS | Peak dedicated VRAM | Peak shared GPU | 10 GiB headroom |
|---|---:|---:|---:|---:|---:|
| 1080p, 128, 3,000 | 396,521,472 B | 367,259,648 B | 61,542,400 B | 301,760,512 B | 9,603,478,528 B |
| 1080p, 512, 1,200 | 398,061,568 B | 364,847,104 B | 61,542,400 B | 301,760,512 B | 9,601,938,432 B |
| 1440p, 256, 1,200 | 403,755,008 B | 364,666,880 B | 96,145,408 B | 301,760,512 B | 9,596,244,992 B |
| 1080p, 512, no-present | 394,633,216 B | 362,213,376 B | 61,280,256 B | 301,146,112 B | 9,605,366,784 B |

These are fixture peaks: small generated assets, no title world/content, and no
frame generation. They do not establish a game-session memory bound. Hard page
faults remain unavailable from `GetProcessMemoryInfo`.

## What is proven, and what is not

Proven:

- the runtime starts a native device/swap chain, uploads complete mip chains
  with readback, refuses to draw before readiness, renders and presents for
  3,000 interactive-loop frames, changes generated environments, retires an old
  texture without a live-reference bypass, and keeps P99 under 40 ms at both
  tested resolutions;
- no measured frame exceeded 50 ms and no readiness gate was bypassed; the
  final 3,000-frame run had 2 frames over 40 ms (max 41.416 ms), so the earlier
  zero-over-40 claim is superseded;
- every rendered frame passed the marker and non-black/colour-diversity oracle.

Not proven, and not claimable from this checkpoint:

- title startup, menus, loading screens, characters, vehicles, roads,
  buildings, water, reflections, shadows, interiors or actual world streaming;
- real controller input or synchronised audio;
- 60 FPS displayed output, 90–120 FPS frame generation, motion vectors,
  temporal history or full rendering correctness;
- sustained title memory boundedness, streaming quality or gameplay FPS.

The 207.5 FPS CP34 synthetic benchmark remains a renderer throughput baseline,
not gameplay performance. The CP34 60 FPS cap-only result (58.876 FPS with no
Present) also does not establish a displayed 60 FPS result.

## Required next integration work

1. Supply an authorised title adapter for guest mapping, D3D12.X command
   translation, title resource lifetimes and shader containers.
2. Supply authorised title content for geometry, BCn/array textures, materials,
   world streaming and interiors.
3. Wire the native XInput/winmm boundaries into a title session with action
   mapping, mixing and a shared presentation clock; hardware pad validation is
   still absent.
4. Add menu/loading UI and actual scene-transition policy.
5. Add bindless/tiered descriptors and asynchronous shader/pipeline promotion to
   the runtime path, not only the benchmark.
6. Add depth, colour, motion-vector and presentation-history capture before
   frame generation; validate pairing and stale-history rejection.
7. Re-run the validation matrix on title content, including high-speed
   traversal, interior transitions and extended sessions.

No authorization or asset boundary was bypassed to produce these results.

See [`TITLE_ADAPTER_ARCHITECTURE.md`](TITLE_ADAPTER_ARCHITECTURE.md) for the
reuse/rewrite audit and the generated title-adapter GPU fixture.

## Evidence

Raw logs: `D:/VIctory-Reborn-evidence/2026-11-30-runtime/`.
CP34 stress evidence: `D:/VIctory-Reborn-evidence/2026-11-30-cp34-stress/`.

The fixture is launched with:

```powershell
target/release/victory-reborn.exe --runtime-smoke --frames 3000 `
  --objects 128 --fps 30 --width 1920 --height 1080
```

It prints `runtime_claim=not-title-not-gameplay` and an explicit unavailable
list before touching the device, so a successful fixture run cannot be mistaken
for a playable title claim.
