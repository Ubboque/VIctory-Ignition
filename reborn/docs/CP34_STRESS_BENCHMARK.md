# CP34 — native-resolution stress and 26,000-pipeline shader library

CP34 extends the integrated, registry-owned D3D12 stress path. It is still a
synthetic renderer benchmark, not a title/gameplay result, and does not attach
Streamline/FSR frame generation.

## Scope

- The same graphics queue, swap chain, `UnifiedRegistry`, `D3dBackingProvider`
  and `TransferQueue` used by the CP33 textured scene.
- Native colour/depth targets at the requested resolution. The app rejects a
  swap-chain size mismatch instead of silently upscaling.
- 10,000 indexed scene draws plus one verification-marker draw per frame.
- Generated meshes, 2,048 texture identities, progressive mip refinement,
  depth testing, opaque/transparent ordering and bounded resource reclamation.
- 15 structural shader feature bits: PBR-style shading, normal perturbation,
  multiple samples, dynamic point lights, synthetic shadow sample, reflection,
  water, branching, fog, caustics, specular, alpha blending, compute-style ALU,
  rim and detail. 26,000 generated HLSL variants compile to 26,000 distinct
  `ps_5_1` bytecode hashes.
- Shadow-map and authentic normal-map sampling are **not** claimed: the shadow
  and normal terms sample generated material textures. There is no separate
  compute queue or compute dispatch; compute is bounded ALU work inside the
  pixel shader. These limitations are also printed by the app.

## Commands

```powershell
cd reborn
cargo run --release -p victory-reborn -- --stress-benchmark `
  --objects 10000 --textures 2048 --width 1920 --height 1080 `
  --frames 10000 --warmup 240 --uncapped --no-present

cargo run --release -p victory-reborn -- --stress-benchmark `
  --objects 10000 --textures 2048 --width 1920 --height 1080 `
  --frames 10000 --warmup 240 --shader-count 26000 `
  --shader-scenario warm --shader-workers 8 --shader-active 24 `
  --shader-pipeline-batch 256 --uncapped --no-present
```

Cold/warm/async shader scenarios are selected with `--shader-scenario`.
`--shader-active` is the rotating material/pipeline window; it is at most 64,
not the entire library. Every variant is cycled across the sustained run.

## Measured results

RTX 3060 12 GB, i5-12400F, Windows. Full frame wall includes preparation,
streaming admission, recording, submission, GPU fence, presentation when
enabled, readback and the periodic memory probe. `fps_loop = frames /
loop_seconds`; old draw-only FPS accounting was corrected before these runs.

| Scenario | FPS | Avg ms | P99 ms | P99.9 ms | OS peak commit | OS peak WS | Peak dedicated | Peak shared |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 512 baseline, 10k draws | 259.812 | 3.849 | 6.143 | 9.881 | 712,269,824 | 519,458,816 | 189,652,992 | 303,243,264 |
| 512 + 26k warm | 203.340 | 4.918 | 8.006 | 11.530 | 3,345,166,336 | 3,103,547,392 | 209,903,616 | 377,692,160 |
| 1080 baseline, 10k draws | 258.033 | 3.875 | 6.110 | 8.714 | 724,660,224 | 522,883,072 | 228,921,344 | 303,243,264 |
| 1080 + 26k warm | 207.519 | 4.819 | 8.148 | 11.613 | 3,357,351,936 | 3,104,546,816 | 249,171,968 | 377,692,160 |
| 1080 + 26k, 30 FPS cap, present | 29.715 | 33.653 | 34.126 | 36.059 | 3,362,119,680 | 3,106,193,408 | 249,434,112 | 379,355,136 |
| 1080 + 26k, 60 FPS cap, no present | 58.876 | 16.984 | 17.476 | 19.354 | 3,355,062,272 | 3,103,772,672 | 249,171,968 | 377,692,160 |

All rows use 10,000 measured frames and 240 excluded warm-up frames. The
startup baseline has one pipeline; the shader rows have 26,000 additional
material pipelines and 24 active variants per frame (250,000 pipeline switches
over the run). `--fps 60` with the hidden swap-chain Present was not used:
the hidden-window DWM path is approximately 30 Hz and is not evidence of a
displayed 60 FPS result.

### Shader and pipeline setup

| Library | Compile wall | Unique bytecode | Cold pipeline create |
|---:|---:|---:|---:|
| 256 | 0.104 s | 256 | 0.072 s |
| 1,024 | 0.390 s | 1,024 | 0.286 s |
| 5,000 | 1.911 s | 5,000 | 1.511 s |
| 10,000 | 3.589 s | 10,000 | 2.665 s |
| 26,000 | 9.992 s | 26,000 | 6.923 s (driver cache warm) |

The first 26,000-pipeline creation on this machine took **161.227 s** with no
driver pipeline cache for these programs. A later process took 6.923 s because
the driver's global pipeline cache had been populated by that first run. The
benchmark does not delete or modify driver caches; both numbers are preserved
in the evidence. Shader compilation itself takes about 10 s and is independent
of that cache.

The 26,000-variant warm run used 105,825,061 B of generated HLSL source,
29,952,000 B of compiled bytecode and 26,000 retained graphics pipelines.
Peak OS private commit was 3,357,351,936 B at 1080p, 2.452 GiB above the
same-resolution no-shader baseline. Peak sampled dedicated VRAM was
249,171,968 B (180.9 MiB), 19.3 MiB above baseline; shared GPU memory was
377,692,160 B (289.2 MiB), reported separately and not added to process commit.
Final private commit/WS were 3,243,470,848 / 2,988,941,312 B.

### Bottleneck attribution

The GPU timestamp average was 0.448 ms in the 1080p 26k run, while CPU bind,
record and submit averaged about 2.99 ms and the frame wall was 4.819 ms.
The 512p and 1080p no-shader results differ by less than 0.1 ms in average
frame wall; 1080p adds only about 37 MiB of dedicated VRAM. The added cost of
the shader library is CPU-side pipeline/material handling, not 1080p
rasterization. Peak VRAM is far below the adapter budget. No hardware
memory-bandwidth counter is available, so a memory-bandwidth-bound conclusion
is not claimed; CPU-bound is the supported conclusion for this synthetic path.

The 30 FPS run is close to, but below, the exact target (29.715 FPS,
33.653 ms average). The 60 FPS cap-only run is 58.876 FPS (16.984 ms) with no
presentation. Both have zero measured frames above 50 ms; the 30 run's P99.9
is 36.059 ms. Presented 60 FPS and displayed frame generation remain
unverified.

## Evidence

Raw logs are under
`D:/VIctory-Reborn-evidence/2026-11-30-cp34-stress/`, including
`uncapped-no-present/extreme-corrected.log`, both 512/1080 warm logs, the
10,000-frame cap logs, and the cold-validation logs. The benchmark prints
OS peaks separately from sampled maxima, final usage, reclamation bytes,
draw counts, marker pixel and mip-completion counts. Hard page faults are not
exposed by `GetProcessMemoryInfo` and are reported unavailable rather than
estimated.
