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
- Live new-save load, 2026-12-01 04:23 (candidate5, before the changed-slot cap):
  - frame 6296.0 ms; 59,625-slot `buffer-view heap pass` took 2,031 ms on `victory-aside`
  - 5,385 copies, 1,388,948,006 bytes; `heap sweep look views` 2,028 ms in 233 parts
  - the title's presents waited 4,515 ms; 42 frames >=50 ms in the window
  - this is the audit's `changed`-slots hole: all changed slots were merged into the sliced pass
  - the held Enter/A fix (180 ms keydown) advanced the controller-only picker; instantaneous SendKeys was missed by the 8 ms GameInput poll
  - after loading, steady title/menu was 30.0 fps / 33.3 ms; gameplay lines reached 12.6-19.0 fps with submit 29-38 ms
- Rebuild with `cap_full_pass` + taken-copy boundary, 2026-12-01 04:31:
  - new-save load reached gameplay/first cutscene with worst frame 278.9 ms at 04:36, not 6.3 s; 512-slot heap passes cost 4-26 ms
  - opening cutscene at 04:39-04:41: 15-18 fps, 55-66 ms; submit 43-56 ms (lists 20-23, refreshes 12-13, card copies 12-17), copyback 10-13 ms, GPU 0 ms idle
  - 10-min run end 04:43: 6.6 fps, 151.7 ms, p99.9 1487.7 ms; host had 482 MB free, 19,471 MB committed, 40,062 page faults/s
  - 1,092 ms present wait; reclaim 51.8 ms with 214 requests deferred; `bake_wait` 22.6 ms; 5.0M placed texture slots, 13,610 MB uploaded
  - host copies 16,610 / 3,013 MB; pool_tex 2,496 MB; buffers 1,509 MB (shadow.rs:596) + 861 MB (shadow.rs:5525)
  - test process stopped at the user's 10-minute limit; this was cutscene/streaming, not steady gameplay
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
- `pass_slots` / `HeapPending`: changed slots wait in a capped, deduplicated queue; the rest of a split full pass waits in a lossless one, so a 59k-slot title frame cannot recreate the 2 s pass and the pass that rebuilds the ranges still covers every slot.
- `run_deferred`: a `Step::Copy` taken on the card now flushes and clears the title-write boundary, so later refreshes are not skipped.
- `strip_clean`: refuses `wide_run` re-entry when called from a `victory-wide-*` worker (slow serial fallback instead of deadlock).
- `texture_keep_for`: under host reclamation the idle host-copy cache is 5 s / 256 MiB per sweep instead of 25 s / 512 MiB; the 04:43 run showed the old cache contributing to 482 MB free RAM and 40k faults/s. Only copies no list or slot names are released; they are remade from title memory.
- Refresh tests: interval coverage/coalescing and title-boundary regression pass.
- Heap slice tests pass, including the bounded changed backlog and the 100,000-slot lossless full pass.

## Overnight run 2 (05:00-05:55): memory trades and the real CPU wall

- `VICTORY_STRIP_FEW=64` was measured and rejected: refresh stayed 19.9-22.7 ms, the extra worker dispatches offset the shorter serial filter, and the scene was slower (12.6 fps). The default is back to **256** in both code and `scripts/play-foxhound.ps1`.
- `VICTORY_LEVELS_ON_DEMAND=1` was measured and rejected: 9.1 fps, p99 711 ms, max 4.35 s, copies 40.8 ms, pool_tex grew to 3.9 GB. Reverted to `0`.
- Window/BAR sweep (same window scene, uncontended except where noted):
  - 1,536 MB BAR: shared 2.59 GB, committed 18.4 GB, 14.7 fps, p50 66.1 ms.
  - 512 MB BAR + 256 KiB windows: shared **4.07 GB**, committed 19.0 GB, 10.7 fps. Rejected; smaller mapped windows push more traffic into shared/driver allocations.
  - **2,048 MB BAR + 512 KiB windows: shared 1,964 MB, committed 17.4 GB, 14.9 fps, p50 67.0 ms, 2,160 MB free** after removing a duplicate instance. This is the first configuration to meet the <2 GB shared target; kept.
- Two `victory run` instances were accidentally live for part of the window-scene sample because the earlier launch was duplicated. They shared GPU and host memory and made the first numbers pessimistic. The menu instance (11 draws, 30 fps) was killed; the interactive instance (3,858-4,469 draws, 12-15 fps) is the retained sample.
- Uncontended steady window scene (2,048 MB BAR, log `victory-nvidia-20261201-054348.log`): submit 53.8-56.9 ms, refresh 19.2 ms in 40 flushes of 5,104 spans (4,386 known clean), card copies 14.0 ms, planning 5.1 ms, copyback 12.1 ms, heap pass 7.4 ms, 14.9 fps, p50 67.0, p95 88.2, p99 97.1, p99.9 103.0. The window's worst frame was 109.6 ms; there was no multi-second stall, but it was not a sub-103 ms window.
- List translation looked like the remaining CPU wall: 39,213 calls/frame and 316.9 ms across six `victory-list` workers in the 04:43 log (205 lists, 321 chunks, 22 submissions/frame); the 05:53 sample counted 34,976-35,042 calls/frame. Ten translation workers were tried and were worse (13.2 fps, 170 MB free) from CPU contention; reverted to six. The 15:55 audit showed this attribution was premature: in the 05:53 sample the buffer sweep's `choose slots` alone took 104 ms in 2 calls (see below), more than any single list cost, so translation is a candidate wall, not a proven one.
- `VICTORY_JOIN_PARTS=16` and `VICTORY_LAND_THREADS=6` showed no reproducible win over 8 parts / 3 landing threads; both reverted. Floating the landing threads added contention rather than shortening copyback.
- Native 30 fps is reached in the title/menu path (11 draws, 30.0 fps, p99.9 34.1 ms) and in the 457-draw dream scene (28.9 fps, p50 33.7 ms, p95 47.9 ms). The 3,858-4,469-draw window cinematic remains 12-15 fps; no movement/mouse input is mapped by the HLE keyboard path, so the interactive world could not be reached in these runs.
- First-load/transition stalls remain: one 3.1-5.7 s frame while shader pipelines compiled (`compiling 441`, `pipe_wait 89.7 ms`, deferred reclaim 233 ms). Once compilation drained, the window scene had no >103 ms frame.
- Visible artifact in the sunlit window scene: dense golden specks across the wall/ground and a white circular object beside the window. These are being treated as missing ray-traced/BVH effects rather than geometry loss from heap slicing: 1,217-1,613 BVH-builder dispatches are dropped per frame and 552-646 ray-resolve dispatches are intentionally omitted. No heap-slice regression was seen in the window frame (the chain-link and frames render).
- Committed memory is now dominated by the title's own working set plus `host_tex` 2.9 GB, `pool_tex` 2.24 GB and 1.85 GB of card buffer blocks. Reaching 10 GB would require evicting active title textures; the 17.4 GB figure is the current honest floor without a re-upload storm.

## State at handover to the user (2026-12-01 16:30)

- Rollback points on `reborn-hybrid` (nothing pushed): `cp42`, `cp43` `62240fde`, `cp44-heap-slice` `2b34d49f`, `cp45-memory-budget` `a1e091e6`, `cp46-bounded-heap-queue` `81c0e210`, then `e0a6c5ad` and the lossless-queue follow-up on top. Every commit from `ada73f00` on is green; `cp45` alone is not (its test still expected the old host-copy limits).
- Full suite: **556 passed, 0 failed, 39 ignored**, exit 0 (`target/cp46-tests3.log`); release build of `victory` exit 0 (`target/cp46-build2.log`).
- Measured configuration: 2,048 MB BAR / 512 KiB windows, `VICTORY_STRIP_FEW=256`, 5 s / 256 MiB host-copy cache under host reclaim, heap passes sliced at 512 slots with bounded queues.
- Best uncontended sample before the scheduler change (window cinematic, `054348`): 14.9 fps, p50 67.0 ms, p95 88.2, p99 97.1, **p99.9 103.0, max 109.6**; submit 53.8-56.9 ms, refresh 19.2 ms, card copies 14.0 ms, copyback 12.1 ms, heap pass 7.4 ms; committed 17.4 GB, shared GPU 1,964 MB, free 2,160 MB.
- Menu path 30.0 fps with p99.9 34.1 ms; dream scene 28.9 fps, p95 47.9 ms. The 3.8-4.5k-draw cinematic remains 12-15 fps; the queues were the measured 104 ms cost in that path, and the fix has not yet been run in the title.

## Audit pass 1 (2026-12-01 15:55) and the heap-sweep backlog fix

- The audit found the real cause of the 05:53 `heap sweep choose slots` blow-up: `BufferSweep.pending` was a plain `Vec<u32>`. Every pass took 512 from the front with `drain` (an O(n) memmove), then `cap_full_pass` spliced the changed overflow (~5-13k slots) back onto the front. `choose slots` climbed 11 -> 74 ms a call and reached **104 ms in 2 calls** in the 05:53 log (frame 8744: `buffer-view heap pass 108 ms in 2 calls`); the lowest indices were re-chosen every pass while high indices were never reached, and the round pass was blocked for as long as the queue was non-empty.
- Fixed in `draw.rs`:
  - `HeapPending`: queue with a read cursor plus one bit per waiting slot. Insert is idempotent, take costs the slice rather than the queue, and the cursor compacts only after 4,096 taken entries.
  - Changed slots wait in a queue capped at 65,536: at the cap the newest wait is refused, not the oldest dropped, so a queued slot is always reached and the round pass covers whatever is refused.
  - The rest of a split full pass is **not** capped: it is bounded by the heap it came from, and dropping any of it would leave the ranges a full pass rebuilds incomplete. Audit pass 2 caught that the first version capped both queues at 65,536 and would have lost ~6k slots on a 72k-slot heap.
  - `sweep_slots` chooses the round's part (or a split full pass) **independently of the backlog**, so every slot is looked at within `VICTORY_HEAP_ROUND` passes even under a changed storm. This removes the starvation of high-index slots.
  - Per pass: the round's part (bounded by slots/round) + 512 of the full-pass rest + 512 changed, instead of an unbounded merged list. `pass_slots` is the single owner of that assembly, and the tests call it rather than a copy.
- New tests (`draw::heap_pass_tests`, 6/6): dedup; bounded backlog under 10,000 changed slots/pass for 1,000 passes; a full pass over 100,000 slots that queues every remaining slot and drains without loss or duplication; and two rounds over 80,000 slots under a 10,000-slot/pass storm asserting every slot is looked at and a pass stays <=2,300 slots.
- Full suite: **556 passed, 0 failed, 39 ignored**, exit 0 (`target/cp46-tests3.log`); release build of `victory` exit 0 (`target/cp46-build2.log`).
- Not yet measured in the title: the fix is unit-tested and compiles, but no game run has been made since it landed, so no FPS/p99.9 change is claimed yet. Expected effect: the ~100 ms `choose slots` cost and its growing memory disappear; whether list translation then dominates is an open question.
- Report corrections from the audits: the window's worst frame was 109.6 ms (not <=103); the 39,213 calls/frame figure belongs to the 04:43 log (05:53: 34,976-35,042); submit is 53.8-56.9 ms in that sample. The tag `cp45-memory-budget` predates the test fix and is not green on its own; `cp46-bounded-heap-queue` is the green checkpoint from audit pass 1, with the lossless-queue follow-up green on top.

## Phone audio and the ray-tracing attempt (2026-12-01 17:45-17:53)

### The phone's audio path

- One of the paths a single feature can go silent through is `chad.dll` (the audio DSP): `XDspSubmitCommand`
  wrote zeros into every stream's output block, so a voice routed through a transform came out silent. Fixed:
  a stream of any kind but `CONVOLUTION` now returns its input block with the command's gains (mono
  `gains[0]`, stereo per interleaved channel), keeping an earpiece/radio effect audible. A convolution's
  output stays silent: the module's comment says the hardware takes partitioned frequency-domain impulse
  responses, and no run has shown whether `ir_floats` is that or a time-domain response. The first command of
  each kind is logged at info (`audio DSP transform command passed through`).
- **The evidence a call would settle** is now in the log at info: the first activation of each DSP stream kind
  (kind, options, frames, channels, `ir_floats`), the first flowgraph command (`first coprocessor command of
  this kind command=1`, already there), an APU connect for a kind other than Opus (a warning, already there),
  and silent XMA voices (below). No run so far has rung a contact, so which path a call takes is still open.
- **The 18:09 session settled the first question.** The title does use the DSP, and the only stream it
  activates is a convolution: `audio DSP stream activated (first of its kind) kind=1 options=0 frames=1024
  channels=1 ir_floats=40960` (18:17:57) — mono 1024-frame blocks with a 40,960-float impulse response (0.85 s
  at 48 kHz). That is the path that still outputs silence, so the transform pass-through is not the one to
  judge the phone by. The same session loaded a coprocessor flowgraph (`first coprocessor command of this kind
  command=1`, 18:19:02), the other silent path (`audio.rs`).
- **The response is named in the log, and can be dumped.** The first activation of each distinct response prints
  `audio DSP impulse response` with its first eight values and its largest and mean magnitude. Which layout it is
  in is **not** claimed: a room's decay in time order and a partition of its spectrum look alike in magnitude, and
  a mean step between neighbours was tried and does not separate them (a decaying response's neighbours are as
  unrelated as interleaved frequencies), so it was removed; the numbers that settle it are the response's own.
  `VICTORY_DSP_IR_DUMP=<dir>` writes each response out whole (`<n>-<kind>-<floats>.ir`, f32), to settle it on one
  session's data. A response that turns out to be in time order makes a bounded convolution for mono 1,024-frame
  blocks implementable.
- **A convolution can be heard without the layout.** `VICTORY_DSP_DRY=1` passes the command's input through with
  its gains, as a block transform already does, so a feature routed through a convolution stream (a call's voice,
  say) is heard unfiltered instead of not at all. Off by default: silence is right for a reverb send, whose
  return is mixed beside the dry signal, so the switch is the one-launch test for a call, not a new default.
- **An XMA voice no longer loses its whole input to a read position that is not a frame start.** The title can
  seek to a bit inside a frame (the hardware's own pointer is always a frame start); the decoder now resumes at
  the next frame (`xma::frame_at_or_after`) instead of producing nothing — the exact `XMA voice produced
  nothing` signature logged at 19:19:19 and 19:48:30 (`frames=0` with a non-zero `read_bit`).
- XMA voices that produced nothing are now named at info (first 8 a run) with input packets, valid inputs, read
  bit and error (`XMA voice produced nothing`), so a silent call in a real session can be traced to its stream.
- Tests: `cargo test --release --locked -p victory-hle --lib --features diagnostics` 179 passed, 2 ignored,
  exit 0 (the same crate's doc test passes too; the DSP tests cover the transform pass-through, a command with no input, the dry switch and the
  response's shape; the XMA tests cover the resume after a seek inside a frame, after a frame that crosses a
  packet's header, past a packet with no frame starts and another stream's packet, and the ring's ends).
- **Not verified in the title:** no run has rung a contact. If a call is still silent, the two new log lines say
  whether its stream reached us and stayed empty; SHAPE's flowgraph mixing (`audio.rs`) remains unemulated and
  is the next suspect after the DSP.

### Ray tracing, tried on this card

- Launched with `VICTORY_BVH_BUILDER=1` (log `victory-nvidia-20261201-174455.log`). The builder ran: "the
  ray-tracing structure builder runs: all of its programs have host pipelines pipelines=53"; `bvh_off 0` (no
  builder draw dropped), the ray-resolve dispatches are no longer omitted (`ray resolve 0` against 552-905
  omitted a frame with the builder off), and the title loaded its BVH packs (`story000_bvh4.rpf`). No rest, no
  quarantine, no crash in the ~7 minutes it ran.
- Cost, a streaming scene of the same class but still making pipelines when stopped (234 in flight,
  `pipe_wait` 56.9-113.0 ms in every sample), so this is a compiling-state comparison, not steady state:
  **5.6-8.1 fps**, p50 168.9-182.8 ms, p95 303-318, p99 390-541,
  p99.9 518-1083; preparing 103.5-139.0 ms (pipe_wait 56.9-113.0 ms with 234 pipelines being made, copies
  47.0-56.4 ms for 81-95 MB, reclaim 49.9-68.3 ms off-thread), copying back 16.7-31.9 ms. Without the builder
  the same scene ran 10.6-17.6 fps, p50 60.5-70.7 ms. First gameplay frame 15,193.5 ms.
- Kept **off**: nothing enables it by accident (`pipeline::builder_runs` requires `VICTORY_BVH_BUILDER=1`; no
  `victory-settings.txt` carries it). `scripts/play-foxhound.ps1` gained an opt-in `-RayTracing` switch for
  trying it, and `docs/README-foxhound.md` now carries the measured figure. At the user's request the
  experiment was stopped and ray tracing left disabled.

## Open questions / risks

- ~~Full test suite never completed within the command window~~ — resolved: 553 passed at `ada73f00`, 555 at `81c0e210`, 556 at the lossless-queue commit, exit 0.
- The heap queue's runtime effect is unmeasured; the first run on the new build should compare `heap sweep choose slots` (was 11-74 ms/call) and p99.9 in the same window scene, and check whether a pass of ~2.1k slots costs less than the storm it replaced.
- Worker-pool reentrancy: guarded against `victory-wide-*` re-entry; audit found no current violating call path.
- Slicing every full pass can leave stale buffer-view descriptors across the pending frames; first-pass slicing already accepted this, but visual/artifact checks are needed.
- `Step::Placed` only clears `Batch::ahead` when `free`; the taken `Step::Copy` case is now handled, but a card-copy test with `VICTORY_CARD_STEPS=2 VICTORY_RELAY=2` is still needed.
- Host RAM is the binding constraint, not VRAM: `pool_tex` was 2.5 GB and host copies 3.0 GB while the OS had 482 MB free. The 5 s host-copy cache helped in early load, but the active working set still puts `os_committed` at 17.4 GB in the window scene. A hard host-copy cap would trade RAM for re-upload cost and has not been attempted.
- The 2,048 MB BAR solves shared memory but not host memory; dedicated VRAM was 7.7/11.3 GB, so there is still headroom to test 3,072 MB if shared ever rises again.
- `VICTORY_INDIRECT_MERGE=1` cannot help this workload yet: the 04:43 line counted 1,960 indirect executions/frame and **0** joinable (1,139 had changed bindings).

## Next stages (in order)

1. Relaunch and load the existing save; capture a 30–60 s steady gameplay window (not intro), including p50/p95/p99/p99.9, submit split, GPU idle, copyback, RAM/shared.
2. Eliminate remaining >100 ms stalls (present/async line, pipeline waits, heap sweep, texture sweep).
3. Reduce submission below 25 ms: card-copy upkeep, refresh front, descriptor mirroring, and list translation (34,976-35,042 calls/frame across six `victory-list` workers in the 05:53 log; a candidate wall, not yet proven against the fixed heap sweep; ten workers were worse).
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
- Push target: `origin` (`trustno1-coder/VIctory-NVIDIA`) was taken down by GitHub on 2026-12-01 (DMCA, Take-Two: `dmca/2026/12/2026-12-01-take-two-2.md`); every push to it returns 403.
- The build is pushed as branch `reborn-hybrid` to `ignition` = `Ubboque/VIctory-Ignition`, a private repo whose `main` shares no commit with this branch; its tip differs from this branch only by `.github/workflows/ci.yml`, which the PAT has no `workflow` scope to push.
- Undo: `git push ignition --delete reborn-hybrid`. The full local branch (with `ci.yml`) is copyable from `D:/VIctory-NVIDIA-main/reborn-hybrid-build.bundle` (`git bundle verify` -> complete history).
