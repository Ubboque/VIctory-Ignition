# Plan: stable native 30 fps — the measured wall, what must fall, and the proof before building

Written 2026-12-01. Branch `reborn-hybrid`. **No lever here is built.** The measurement in
§2b is; by request, §6 defines what has to be measured to *know* the target is reachable
before any lever is written.

Every figure names its log and timestamp; nothing is averaged across runs.

## 1. What "stable native 30" means

Native frames (no frame generation) in the **streaming interior scene** — the house with the
sunlit window, the scene the user sees as "interiors look bugged" — after pipelines and
streaming have warmed, over a 60 s window:

- **p50 ≤ 30 ms**, **p99 ≤ 34 ms**, **max ≤ 50 ms**.
- GPU **wait** ≤ 5 ms a frame (the log's "on the GPU" is a wait, not GPU busy).
- Host memory no worse than this scene's baseline: committed ≤ **21.4 GB**, free ≥ **400 MB**,
  hard faults ≤ **35k/s**; shared GPU ≤ **4.2 GB**.

The window cinematic (2,210–4,675 draws) is the reproducible proxy. The HLE keyboard path maps
only face buttons, so the harness cannot walk the player; a gameplay claim needs the user's
hands or a new input mapping, which is out of scope here.

**Control, not proof:** the warm menu in `victory-nvidia-20261201-174455.log` at 17:45:52 runs
**30.0 fps, 33.3 ms, p50 33.3, p99 33.5, max 33.5** with 0.2 ms preparing. It shows the layer's
fixed cost can sit at 33.3 ms; it does not show the scene can.

## 2. Baseline — one scene, per-cell sources

Scene: `victory-nvidia-20261201-172321.log`, window/house, 1080→1440 DLSS performance, no ray
tracing, 2,723 draws/frame. The refresh line (17:31:59) and the fps line (17:31:16) are the same
run in adjacent seconds, not the same frame.

| Stage | 17:31:16 fps line | 17:31:59 preparing line | Heavier minute (17:28:46) | Heavy stream (`…-180947`, 18:32:59 / 18:33:16) |
|---|---|---|---|---|
| Frame | 63.1 ms, **15.8 fps** | 64.5 ms submissions | 92.8 ms submissions | 182.6 / **304.6 ms** |
| p50 / p99 | 66.9 / 98.5 | — | — | 121.8 / 500.0 |
| Preparing | 53.6 | 64.5 | 92.8 | 182.6 / 209.3 |
| Refresh | — | **22.6 ms**, 43 flushes of 7,990 (6,958 clean) | **35.2 ms**, 46 flushes of 8,927 (7,699 clean) | 128.2 ms, 40 flushes of 8,151 / **141.5 ms**, 39 flushes of 12,638 |
| Lists' steps | — | 32.3 (refresh 22.6 + 9.7 other) | 48.3 | 42.8–144.7 / **158.4** |
| Copies to the card | 24.4 / 45.0 MB | 15.5 | 24.3 | 21.1–26.4 / **145.8 ms, 118.4 MB** |
| Copyback | 10.9 / 0.4 MB | — | 11.1 | 14–33 / 16–33 |
| List translation, all workers | — | — | 41,835 / 532.6 ms, 6 workers | 52,556 / 722.0 / 73,880 / 1,643.5 |
| Write watch | — | 5.5 (0.7 finding what to ask) | 1.3 | 6.2–8.4 |
| Textures | 2.4 / 33.1 MB | — | — | 1.1–3.5 |
| Reclaim (off-thread) | 8.22 | — | — | 3.2–7.6 |
| GPU wait | 0.8 | — | 2.1 | 0–2 |
| Memory (17:32:59) | 21,305 MB committed, 504 MB free, 30,035 faults/s, shared GPU 3,858 / 7,452 MB | | | 21.1 GB, 185 MB, 26–66k/s |

Copies: 45.0 MB in 24.4 ms is **1.84 GB/s**; 118.4 MB in 145.8 ms is **0.81 GB/s**. This is a
host copy out of the title's pages, so the 30k faults/s are part of the cost — not a PCIe limit.

### 2b. P1 result — measured 2026-12-01 19:17, house scene

`victory-nvidia-20261201-191147.log` (release + diagnostics, the new filter/update split):

- Frame **69.5 ms**, p50 67.5, preparing 55.4–65.1, GPU wait 0.0, copyback **11.4 ms**.
- Refresh **20.6 ms** in 38 flushes of 8,407 spans, split on that same frame: **2.2 ms filtering,
  12.9 ms updating**; over 19:17:15–22 the filter is 1.6–2.3 ms and the updates 12.2–14.8 ms.
  The other ~5.5 ms is span gathering and queueing; the watch asking is a separate 6.0 ms in
  the preparing line.
- Copies to the card **23.7 ms / 42.4 MB = 1.79 GB/s**. The title's own copies are only
  6,883 / 4.6 MB; the rest is inferred to be refreshed bytes going up (the send path is not
  yet read, so this is an inference the P2 copy gate must confirm).

**Verdict: L1 as planned is dead.** Skipping clean spans can save at most ~2 ms, not 17.6.
The 22.6 ms "refresh" in §2 was the copying after the filter, not the filter. The money is in
one 42 MB move to upload memory at 1.8 GB/s (23.7 ms) and the copyback (11.4 ms).

## 3. What the numbers say

- **The GPU is not the wall.** GPU wait is 0–2 ms while the submitting thread spends 54–209 ms.
- **Three serial stages on the submitter are the wall**: refresh (22.6–141.5 ms), copies to the
  card (15.5–145.8 ms), copyback (10.9–33 ms). In the best minute they are 58 ms of the 63.1 ms
  frame; in the tail they are ~320 ms against a 33.3 ms target.
- The P1 split (§2b) puts the cost inside refresh in the **copying** (12.9 ms), not the span
  filter (2.2 ms): the clean spans are found cheaply; the bytes are moved when they changed.
- The heap pass runs on `victory-aside` (`host/aside.rs:60`) and is not counted as a submitter
  saving. Reclaim (8.22 ms) is off-thread too, but competes for memory bandwidth.
- The write watch's asking is a separate 6.0 ms a frame on the submitting thread; the filter's
  own journal questions are inside the 2.2 ms. The 42 MB upload (23.7 ms) is the largest single
  stage left.

## 4. The gap and what must fall

- p50 66.9 → 30 needs **36.9 ms** (the 17:31 scene; P1's p50 67.5 makes it 37.5); p99 98.5 →
  34 needs 64.5 ms.
- As first written, before P1 measured the split (kept as the record; §2b supersedes its L1 row):

the three stages are serial on the submitter (refresh → copies → copyback), so their savings
add. Against the **honest** refresh sample (22.6, not 35.2):

| Lever | Now | Target | Saving | Owner / measure point |
|---|---|---|---|---|
| L1 refresh | 22.6 ms, 43 flushes, 7,990 spans | ≤ 5 ms | 17.6 | `host.rs::strip_clean` + `watch` |
| L2 copies to the card | 24.4 ms / 45 MB | ≤ 10 ms | 14.4 | send path, `host.rs` |
| L3 copyback | 10.9 ms | ≤ 4 ms | 6.9 | `land`, `host.rs` |
| **L1–L3** | | | **38.9** | 5% margin over 36.9 |
| L4 lists' other work | 9.7 ms | ≤ 3 ms | 6.7 | `list::thin`, submitter side |
| **L1–L4** | | | **45.6** | 24% margin |

The margin on L1–L3 alone is too thin to commit to; **L4 is part of the required set**, not a
reserve. The heavier minute (35.2 refresh) would give more headroom, but the gate uses the
best sample so the plan cannot pass on a lucky frame.

**After P1 the arithmetic above no longer holds.** The measured removable work is:

| Measured lever | Now | Target | Saving |
|---|---|---|---|
| copies to the card (42 MB at 1.79 GB/s) | 23.7 ms | ≤ 10 ms (≥4 GB/s) | 13.7 |
| copyback | 11.4 ms | ≤ 4 ms | 7.4 |
| refresh updates | 12 ms | ≤ 8 ms | 4.0 |
| **total** | | | **25.1 ms** against a 36.9 ms gap |

That is **11.8 ms short of 36.9 on paper**, so the copy gate (§6) has to pass before anything
is built: 30 fps is not reachable by these levers as stated. The remaining question is the 42 MB
itself: `VICTORY_SEND_CHANGED` is off, and the copy path writes 42 MB a frame into
write-combined upload memory at 1.79 GB/s, then the shadow already holds the same bytes. If
sending only changed ranges cuts the 42 MB, or a streaming-store copy takes 1.79 GB/s to ≥4 GB/s,
or the shadow update and the upload become one pass, the gap can close. If not, 30 fps native
is out of reach on this CPU and the honest next step is a lower target or a different upload
architecture, not another lever.

## 5. The levers

**L2 — copies to the card.** 42.4 MB at 1.79 GB/s (§2b) goes into upload memory; whether the
cost is the title's pages or the write-combined destination is what the P2 copy gate must separate.
Batch contiguous ranges into 1–4 MiB copies, copy only the front of the next submission, and keep
the card-side compare so unchanged bytes are not re-sent. Target 23.7 → ≤ 10 ms. Risk: larger
copies delay first use — measure the first frame after load too. §6 narrows this: the bytes are
read out of the title's pages whatever is sent, so a lever that only narrows the send cannot
reach the target — the read itself has to get cheaper (larger pieces, fewer faults).

**L3 — copyback.** Keep results on the card until the title reads them (`VICTORY_LAND_SKIP`
already does part of this) and land on a worker behind a fence instead of the submitter. Target
11.4 → ≤ 4 ms (§2b). Risk: a read before the fence must force a wait; count those, keep
under 1%.

**L4 — lists' other work.** Take the remaining per-submission list work off the submitter and
merge pieces. Target 9.7 → ≤ 3 ms.

## 6. The proof before building (go/no-go)

**P1 (done 2026-12-01): failed.** The filter is 2.2 ms; L1 is out (§2b). No lever is written.

**P2 (run 2026-12-01 19:48–19:59): inconclusive.** `victory-nvidia-20261201-194109.log` with
`VICTORY_SEND_CHANGED=1` and the fixed counter (it prints real flushes, 1–25 a frame):

- Title screen **30.0 fps, p99 33.6**.
- The house scene (97 frames with preparing ≥ 10 ms) is not controlled: the player moved and
  the scene streamed. It spans **p50 33.3–134.9**, copies **15.9–90.7 ms / 19.2–64.9 MB**,
  reclaim **3.40–357.5 ms**; the title's own copies fall to **1.4–3.4 MB** (from 4.6). (The
  0.1 MB / 33.3 ms low end in the raw log is the menu and load frames, not the house.)
- So the copy switch is a **wash**, not a win and not a miss: some samples beat the 23.7 ms
  baseline and some are far worse. "Proven" is not a conclusion this sample supports.
- **The code says why the switch cannot win as written** (19:59:32; `Shadow::take` vs
  `Shadow::copy`): the on path still reads **every page of every refreshed span** — 13.7 MB of
  pages in that frame — and only then compares, writing the **2.1 MB** that changed into the
  copy instead of the span's whole bytes. The off path's `copy` moves the same span in one copy.
  So both read the same bytes; the on path adds a compare pass and saves writes into
  host memory, and `copy_stale` returns the span's bytes either way. That is why the frame
  line's "copies" cannot tell the two runs apart (an earlier draft read 21.5 MB / 20.7 ms on
  against 44.6 / 24.4 off as if it could; those are different scenes). What the switch does add
  is measured: **87,882 runs** of ~24 bytes each, one per changed stretch, where the off path
  writes whole spans. L2's lever therefore cannot be "send fewer bytes": it has to be "read
  fewer pages", and the write watch cannot say which dwords of a page changed without the read
  that finds them.

**Both gates are open, not failed:** L1 is out (P1), and P2 needs the controlled A/B — the same
window spot, standing still, **three 60 s windows off, then three on** — before anything is built
or stopped. A single sample of a metric that spans 15.9–90.7 ms in one scene cannot decide it.
The controlled windows still decide; what they must record is the send's own spans
(`VICTORY_TIMELINE`'s "copies in the card's memory: what changed" and ": taken"), not the frame
line's copies.

**P3/P4 — only after P2 passes.** A/B L2 copies, L3 copyback and L4 lists in the P0 scene, one
checkpoint each, then 60 s at the §1 numbers with the p99 frame's causes attributed to them.

## 7. Order, checkpoints, rollback

1. P0/P1 (done 2026-12-01: P1 failed — §2b).
2. P2 controlled A/B (standing still, three 60 s windows off, then three on,
   `VICTORY_SEND_CHANGED`); stop only if every on-run's **send spans** (`VICTORY_TIMELINE`) and
   p50 are below every off-run's by a margin — not the frame line's copies, which both paths
   report alike (§6).
3. L2 copies → tag `cp50-copy-batches`.
4. L3 copyback → tag `cp51-land-async`.
5. L4 lists only if the gate still misses → tag `cp52-list-offload`.
6. P4, then defaults and docs.

Existing tags `cp42`–`cp48` stay as rollback points; the legacy profile is never changed
without its own switch.

## 8. Risks and stop conditions

- **Title's own threads** (P1's 60% gate): the hard stop. If the title alone needs > 33.3 ms,
  no layer change reaches 30.
- **Host memory**: 21.3 GB committed and 504 MB free is the scene's floor today; if the copies
  cannot hold it (or faults rise), the plan stops rather than trading the CPU wall for swapping.
- **The scene is a proxy**: no mouse/movement in the HLE path; "gameplay 30" needs the user.
- **Artifacts** (golden specks, white disc) are separate; the measurement uses the same picture.
- **Ray tracing stays off**; it costs roughly half the frame rate.

## 9. Immediate next actions

- P1 done (§2b): the filter is 2.2 ms; L1 is out.
- P2 §6 is open, and the code says why it cannot win as written: the on path reads the same
  pages as the off path and adds a compare and 87,882 runs. Before another A/B, record the send's
  own spans with `VICTORY_TIMELINE` rather than the frame line's copies, which `copy_stale`
  reports the same in both paths.
- If the batched send wins: build the switch on and keep L2/L3. If not: **no lever this plan
  knows reaches native 30 on this CPU** — the only remaining path is an upload architecture
  that does not copy the shadow at 1.8 GB/s.
- Audio, the other open defect: the DSP's response shape is now named in the log (once per
  size) and can be dumped (`VICTORY_DSP_IR_DUMP`), and `VICTORY_DSP_DRY=1` passes a
  convolution's input through, so a silent call can be told from a silent reverb send in one run.
