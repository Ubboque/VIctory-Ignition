# Reborn CP34 — native-resolution and shader-library memory report

- Branch: `rebuild-from-scratch`
- Directory: `D:/VIctory-NVIDIA-main/VIctory-NVIDIA-main/reborn`
- Python effect: none; CP33 was the last benchmark checkpoint before this work.
- Build: `cargo build --release -p victory-reborn`
- Evidence: `D:/VIctory-Reborn-evidence/2026-11-30-cp34-stress/`
- Hardware: NVIDIA RTX 3060 12 GB, Intel i5-12400F, Windows x64.
- Measurement source: `GetProcessMemoryInfo` for OS peaks/current process memory,
  DXGI `QueryVideoMemoryInfo` for process-scoped dedicated/shared GPU usage, and
  D3D12 timestamp queries for GPU execution. Hard page faults are unavailable.

## Scope

Synthetic integrated renderer; 10,000 measured frames, 240 warm-up frames,
10,000 scene draws plus one verification-marker draw per frame, 1.48 million
submitted triangles per frame and 2,048 generated textures. No title assets,
game process, frame generation, or gameplay claim.

## Native 512/1080 comparison

| State | Avg FPS | Avg frame wall | OS peak private commit | OS peak WS | Peak dedicated VRAM | Peak shared GPU |
|---|---:|---:|---:|---:|---:|---:|
| 512 baseline | 259.812 | 3.849 ms | 712,269,824 B | 519,458,816 B | 189,652,992 B | 303,243,264 B |
| 512 + 26k warm | 203.340 | 4.918 ms | 3,345,166,336 B | 3,103,547,392 B | 209,903,616 B | 377,692,160 B |
| 1080 baseline | 258.033 | 3.875 ms | 724,660,224 B | 522,883,072 B | 228,921,344 B | 303,243,264 B |
| 1080 + 26k warm | 207.519 | 4.819 ms | 3,357,351,936 B | 3,104,546,816 B | 249,171,968 B | 377,692,160 B |

The 26k library's measured OS peak delta over the same-resolution baseline is
2,632,691,712 B at 1080p (2.452 GiB); dedicated VRAM delta is 20,250,624 B
(19.3 MiB), shared GPU delta 74,448,896 B (71.0 MiB). These deltas include
105,825,061 B source, 29,952,000 B compiled bytecode and 26,000 retained PSOs;
they are not an allocation-stack attribution.

The 1080p baseline costs about 11.8 MiB more private commit and 37.5 MiB more
dedicated VRAM than 512p, with essentially unchanged frame time. The shader
library, not resolution, is the large memory and CPU cost.

## Final usage and reclamation

1080 + 26k warm final: private commit 3,243,470,848 B (3.021 GiB), working set
2,988,941,312 B (2.783 GiB), dedicated 249,171,968 B (237.6 MiB), shared
377,692,160 B (360.2 MiB). 10,485,760 B (10 MiB) was reclaimed by ten bounded
scratch upload/release cycles during measurement; live texture/geometry
resources were not reclaimed. The 512 + 26k run used 10,485,760 B for the same
cycles.

Cold 26k setup: 9.992 s compile and 2,951,860,224 B OS peak commit; dedicated
62,066,688 B. First-ever PSO creation was 161.227 s; later cached-driver runs
were 6.923 s. The benchmark did not clear the driver cache.

Project 10 GB headroom at the highest observed OS peak (3,362,119,680 B) is
6,637,880,320 B = 6.18 GiB. Adapter-reported 12,701,401,088 B dedicated VRAM
against peak dedicated 249,434,112 B leaves 12,451,966,976 B = 11.60 GiB.
Shared GPU memory is not added to either headroom calculation.

## Caveats

- The 30 FPS cap measured 29.715 FPS; the 60 FPS cap-only (no present) measured
  58.876 FPS. Presented 60 FPS and displayed frame generation are not claimed.
- The hidden-window DWM Present path is about 30 Hz and cannot establish a
  displayed 60 FPS result.
- Shadow-map sampling, authentic normal maps, separate compute dispatch,
  motion vectors and frame generation are not implemented in this stress path.
- GPU execution remained below 0.6 ms; CPU submission/pipeline handling is the
  measured bottleneck. No GPU bandwidth counters were available.
