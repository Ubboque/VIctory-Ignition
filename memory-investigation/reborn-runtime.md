# Reborn runtime fixture — memory and performance report

- Branch: `rebuild-from-scratch`
- Directory: `D:/VIctory-NVIDIA-main/VIctory-NVIDIA-main/reborn`
- Scope: guarded synthetic runtime fixture, not title gameplay
- Build: `cargo build --release -p victory-reborn`
- Evidence: `D:/VIctory-Reborn-evidence/2026-11-30-runtime/`
- Measurement: full frame wall, D3D12 timestamps, `GetProcessMemoryInfo`,
  DXGI `QueryVideoMemoryInfo`. Hard page faults: unavailable.

## Fixture results

| Workload | Frames | FPS | Avg | P99 | P99.9 | Max | >40 ms | >50 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1920x1080, 128 objects, present, 30 Hz | 3,000 | 29.709 | 33.655 ms | 34.264 ms | 39.830 ms | 41.416 ms | 2 | 0 |
| 1920x1080, 512 objects, present, 30 Hz | 1,200 | 29.708 | 33.655 ms | 34.230 ms | 35.959 ms | 39.459 ms | 0 | 0 |
| 2560x1440, 256 objects, present, 30 Hz | 1,200 | 29.716 | 33.647 ms | 34.192 ms | 34.868 ms | 35.299 ms | 0 | 0 |
| 1920x1080, 512 objects, no present, uncapped | 1,000 | 523.756 | 1.909 ms | 2.566 ms | 3.497 ms | 3.497 ms | 0 | 0 |

The presented rows are limited by the hidden-window DWM path near 30 Hz. They
do not establish a 60 FPS display or gameplay performance. The uncapped row has
no displayed output.

## Memory

| Workload | OS peak commit | OS peak WS | Dedicated VRAM peak | Shared GPU peak |
|---|---:|---:|---:|---:|
| 1080p/128/3000 | 396,521,472 B | 367,259,648 B | 61,542,400 B | 301,760,512 B |
| 1080p/512/1200 | 398,061,568 B | 364,847,104 B | 61,542,400 B | 301,760,512 B |
| 1440p/256/1200 | 403,755,008 B | 364,666,880 B | 96,145,408 B | 301,760,512 B |
| 1080p/512/no-present | 394,633,216 B | 362,213,376 B | 61,280,256 B | 301,146,112 B |

Project 10 GB headroom at the highest fixture OS peak (403,755,008 B) is
9,596,244,992 B = 8.94 GiB; the final 3,000-frame run's peak was 396,521,472 B,
leaving 9,603,478,528 B. Dedicated VRAM headroom against adapter-reported
12,701,401,088 B at 96,145,408 B peak is 12,605,255,680 B = 11.74 GiB. Shared
GPU memory is reported separately and not added to process commit.

The fixture has only generated 32x32/64x64 textures, 48 small buffers and 61
copy items. Its low memory does **not** establish the under-10-GiB target for a
title session; the CP34 26,000-pipeline stress peak of 3,357,351,936 B remains
the larger synthetic upper bound, also not a title result.

## Readiness/streaming observations

- Initial required set: 20 resources; 20 ready, 0 missing.
- Environment B preload: 6 mip items, all submitted and verified by frame 12;
  full mask `0x7f`, `first_mip=0`; transition at frame 300 had 0 missing.
- Copy stats at 3,000 frames: 18 batches, 61 items, 135,496 bytes submitted and
  verified; 5 backpressure events, 0 capacity waits, 7 required waits totaling
  10.233 ms, max 1.565 ms.
- Old environment texture retired after the first fenced environment-B draw:
  5,460 B reclaimed; final required set 20 (21 after adding B, minus retired A).
- Readback checked each frame: magenta marker, non-black coverage and unique
  colours; no frame failed.

## Tests and reproduction

- `cargo test --workspace --all-targets`: 195 passed (27 title-adapter,
  2 native platform, 60 runtime).
- `cargo test -p victory-reborn-runtime` repeated 10 times: 60 passed each time.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- CP34 checkpoint: `db70962f`.

## Gaps

No title assets or D3D12.X command capture, no title PSO/root-signature consumption
of translated DXIL, no menu/loading UI, no bindless material system, no motion
vectors/temporal history, and no frame generation. Native XInput and winmm output
boundaries exist and were probed, but are not title-integrated; slot 0 reported
a zero-state device, so button mapping was not hardware-validated. The final 3,000-frame run had 2 frames over
40 ms, so the earlier zero-over-40 wording is not carried forward. The title experience and 60 FPS frame-generation target
remain unverified and must not be inferred from this report.
