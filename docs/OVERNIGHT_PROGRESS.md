# Overnight optimisation progress — 2026-12-01

Branch: `reborn-hybrid`
Starting HEAD: `62240fde` (CP43 hybrid baseline)

## Verified baseline / checkpoints

- Existing incremental first heap pass, profile alignment, `LAND_SKIP`: loading worst pass reduced from 3.78 s to 120 ms in the earlier run.
- New-save first gameplay frame (before all-pass slicing):
  - frame 6051.8 ms, p99.9 6051.8 ms
  - 2.47 s full buffer-view heap pass, 41,318 slots, 39,767 views, 1.15 GB
  - 5.36 s present wait attributed to the heap pass
  - preparing 2231.7 ms, copies 580.0 ms / 1677.8 MB
- After refresh interval dedup + parallel clean-span filter:
  - refresh cost 21.7 ms -> 9.8–11.8 ms in one scene (5,641 spans, 4,972 clean)
  - a heavier new-save scene: 16.4 ms (7,901 spans, 6,919 clean)
- After all-full-pass slicing at 512 slots:
  - first gameplay-scale window: no frames >=50 ms, p99.9 42.4 ms
  - preparing 27.0 ms; card-copy upkeep 22.8 ms in a low-draw intro window
  - no `buffer-view heap pass` stall in that window
- Remaining large costs:
  - steady submission often 28–38 ms; card-copy upkeep 5.7–22.8 ms
  - GPU busy at/near 33.3 ms; frame 48–61 ms in the new-save intro
  - commit 12.7–19.9 GB, shared GPU 1.9–3.4 GB
  - copyback 8.5–20 ms; landing/read-back lists 10–55 ms

## Changes under test

- `HostList::defer_refresh`: replaces exact-range dedup with sorted disjoint interval coverage/coalescing, cleared on title writes.
- `strip_clean`: filters clean refresh spans on the kept worker pool in 64-span chunks, one journal guard per chunk; serial below 256.
- `front_spans`: title-writing steps now emit `Touch::Title`; the front walk stops there, so bytes after a title write are not pre-copied.
- `heap_buffer_pass`: every full pass is sliced at 512 slots (not only while loading), pending slots carry across frames.
- Refresh tests: interval coverage/coalescing and title-boundary regression pass.
- Heap slice tests pass.

## Open questions / risks

- Full `cargo test -p victory-gpu --lib --features diagnostics` has not completed within the 5-minute command window; it must be run in the background and its real exit status recorded.
- Worker-pool reentrancy: `strip_clean` calls `shadow::wide_run` from the submitting thread; no wide worker calls `Host::submit`, but this needs an audit.
- Slicing every full pass can leave stale buffer-view descriptors across the pending frames; first-pass slicing already accepted this, but visual/artifact checks are needed.
- `STEP::Placed` only clears `Batch::ahead` when `free`; refresh ordering around card copies needs audit.

## Next stages (in order)

1. Relaunch and load the existing save; capture a 30–60 s steady gameplay window (not intro), including p50/p95/p99/p99.9, submit split, GPU idle, copyback, RAM/shared.
2. Eliminate remaining >100 ms stalls (present/async line, pipeline waits, heap sweep, texture sweep).
3. Reduce submission below 25 ms: card-copy upkeep, refresh front, descriptor mirroring, list translation.
4. Reduce copyback/landing cost and GPU idle-behind-us.
5. Memory: committed <=10 GB, shared <2 GB; host_tex/pool/scratch/buffer blocks.
6. GPU: keep under 33.3 ms; inspect detile, texture uploads, copy queue.
7. Artifacts: verify bindless heap slicing leaves no missing geometry; compare screenshots.
8. Checkpoint commit/tag after each safe win; run audit and fix material findings.

## Automation notes

- Launch command:
  `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/play-foxhound.ps1 -Exe 'D:\GTA6\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe' -SeriesS -Res 1080to1440 -Dlss performance -Fps 30 -Warm`
- `scripts/press-enter.ps1` sends one Enter to `victory.exe` after activating its window.
- Logs: `%LOCALAPPDATA%\victory\logs\victory-nvidia-*.log`.
- Do not push remotely.
