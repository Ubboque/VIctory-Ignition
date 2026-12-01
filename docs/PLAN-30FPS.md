# Plan: stable native 30 fps — the measured wall, what must fall, and the proof before building

Written 2026-12-01. Branch `reborn-hybrid`. **Nothing here is built yet**, by request: the
plan's last section defines what has to be measured to *know* the target is reachable before
a line of it is written.

## 1. What "stable native 30" means

- Native frames (no frame generation), 33.3 ms apart, in a **streaming interior scene** — the
  house with the sunlit window, the scene the user sees as "interiors look bugged".
- Acceptance, over a **60 s window** (pipelines warm): p50 ≤ 30 ms, p99 ≤ 33.3 ms, max ≤ 50 ms,
  **zero frames ≥ 50 ms**, no frame ≥ 100 ms. GPU work ≤ 30 ms a frame.
- The window cinematic (3,858–4,675 draws) is the reproducible proxy. The HLE keyboard path
  maps only face buttons, so the player cannot be walked through the world by the harness; a
  claim about "gameplay" has to be made on this scene, and the menu (30.0 fps already) and the
  dream scene (28.9 fps) are the controls that show the ceiling is real.

## 2. Baseline, measured (no ray tracing; 2,048 MB BAR / 512 KiB windows; strip 256)

| Stage | Steady house (`…-180947`, 17:32) | Heavy stream (`…-180947`, 18:33) | Window sample (`…-054348`) |
|---|---|---|---|
| Frame | **63.5 ms** p50 69.1 | **304.6 ms** p50 121.8 | **67.0 ms** p50, p99.9 103 |
| Native fps | 13.9–15.8 | 3.3 | 14.9 |
| Preparing (submitter) | 52.8 ms | 209.3 ms | 53.8–56.9 ms |
| Lists' steps in it | ~48 ms | **158.4 ms** | — |
| … of which refresh | **35.2 ms** in 46 flushes of 8,927 spans (7,699 clean) | **141.5 ms** in 39 flushes of 12,638 (11,021 clean) | 19.2 ms |
| Copies to the card | **24.3 ms** / 40.7 MB | **145.8 ms** / 118.4 MB | 14.0 ms |
| Copyback | 11.1 ms | 16–33 ms | 12.1 ms |
| Heap passes | 15.0 ms | 10–24 ms | 7.4 ms |
| List translation (all workers) | 41,835 calls / 532.6 ms, 6 workers | 73,880 calls / 1,643.5 ms | 34,976–35,042 calls |
| Waiting for the submission lock | 0–34 ms | 33.9 ms | — |
| Textures | 1.8 ms / 31.1 MB | 3.5 ms / 37.2 MB | — |
| On the GPU | 0–2 ms attributed | 0–2 ms | GPU near idle |
| Committed / free / faults | 21.1 GB / 185 MB / 26–66k/s | same | 17.4 GB / 2,160 MB / — |
| Shared GPU | 1,964 MB | 1,964 MB | 1,964 MB |

The menu already runs **30.0 fps with p99.9 34.1 ms** and 0.2–2.7 ms of preparing, and the
dream scene runs **28.9 fps**. So 33.3 ms frames are reachable by this layer; the gap is the
work that streaming interiors add.

## 3. What the numbers say

- **The GPU is not the wall.** 0–2 ms of GPU work is attributed in these samples while the
  submitting thread spends 53–209 ms preparing. The scene is CPU-side.
- **The wall is three algorithms, not a hundred small things**: refresh span filtering
  (35–142 ms), copies to the card (24–146 ms), and copyback/landing (11–33 ms). Together they
  are 70–320 ms a frame against a 33.3 ms target.
- Both the steady scene and the worst tail show the *same* three components growing together,
  so a fix that halves them is testable in either.
- The 11,021 of 12,638 spans "known to copy nothing" are walked and filtered every flush.
  The work is proportional to *spans*, not to *dirty bytes* — that is why it scales with the
  scene instead of staying flat.
- 40.7 MB at 24.3 ms is ~1.7 GB/s; 118.4 MB at 145.8 ms is ~0.8 GB/s. PCIe 4.0 x16 has
  ~25 GB/s, so the copies are call-bound, not bandwidth-bound.

## 4. The gap arithmetic

- Steady: 69.1 → 33.3 needs **36 ms** off the critical path.
- Heavy: 121.8 → 33.3 needs **89 ms**.
- The identified removable work:

| Lever | Now | Target | Saving |
|---|---|---|---|
| L1 refresh: dirty-page bitmap instead of re-walking every span | 35–142 ms | ≤ 5 ms | 30–137 |
| L2 copies: fewer, larger, only what the frame reads | 24–146 ms | ≤ 10 ms | 14–136 |
| L3 copyback/landing: keep on the card, land asynchronously | 11–33 ms | ≤ 4 ms | 7–29 |
| L4 list translation: fewer pieces and flushes on the submitter | 48 ms (lists' steps) | ≤ 15 ms | 33 |
| L5 heap passes off the submitter | 15 ms | ≤ 5 ms | 10 |
| L6 submission-lock contention | 0–34 ms | ≤ 2 ms | up to 32 |

L1–L3 are 51 ms of measured steady work against a 36 ms gap: even after 30% overlap and
contention loss they clear it. The heavy 89 ms needs L1–L4. That is the case for feasibility —
but it is a *paper* case until §5 measures the components on the real path.

## 5. The proof before building (go/no-go)

No feature is written until all of P1 and P2 pass. If any gate fails, the plan stops and the
measured shortfall is reported instead.

**P0 — a frozen scene.** Capture one reproducible 60 s run of the house scene with the
current build (start, wait for the window, no ray tracing) and keep its log as the baseline.
Every later comparison is the same scene, same build profile, same 60 s.

**P1 — budget audit (no code change).** From P0's log, compute for three runs:
- the submitting thread's wall time split (refresh, copies, copyback, lists' other work,
  lock wait), and
- the CPU time of the six translation workers and the aside thread (to see what is hidden).
Gate: the median removable sum must be **≥ 45 ms** in the steady scene, and the three largest
components must be the same as in §2 (no surprise wall).
Second gate: `preparing` + submission-lock wait + GPU wait must account for **≥ 60%** of the
frame. If more than 15 ms a frame is unexplained (the title's own threads on this 12-thread
CPU), that share has to be measured before any lever is built — a layer win cannot make the
title's own work smaller, and the plan stops if the title alone needs > 33.3 ms.

**P2 — off-line microbenchmarks on real traces (no game, no layer build).**
- Export one run's refresh span lists and copy ranges (a diagnostics dump, ~2,000 lines).
- Replay them against a prototype of L1: a per-64 KiB dirty bitmap set by writes, so refresh
  filters by bitmap and strips only dirty spans. Gate: **≤ 5 ms** for the same span volume
  that costs 35 ms today.
- Prototype L2: batch the same byte ranges into larger copies (1–4 MiB) against a staging
  buffer, measure GB/s. Gate: **≥ 4 GB/s** and ≤ 10 ms for 40 MB.
- If either prototype misses, the plan stops: the remaining levers cannot cover the gap alone.

**P3 — A/B each lever behind an existing-style env switch, in P0's scene.** Acceptance per
lever: its named stage falls by ≥ 60% of the §4 target, p50 does not regress, memory does not
grow. One lever at a time, one checkpoint tag each.

**P4 — final acceptance.** After L1–L3 (and L4 if P1 shows lock contention): 60 s at
p50 ≤ 30, p99 ≤ 33.3, max ≤ 50, no frame ≥ 50 ms. Only then is the full set committed as the
new default.

## 6. The levers in detail

**L1 — refresh by dirty pages.** Today every flush walks its submission's spans and asks
whether each is clean. The title already tells the layer every write (that is how spans are
known clean); keep a bitmap of 64 KiB pages written since the last refresh and let the flush
skip clean spans by page instead of by span. Expected: refresh proportional to dirty bytes
(usually a few MB), 35 → < 5 ms. Risk: a missed write mark becomes a stale read; the existing
span journal stays as the fallback, and the A/B must show identical bytes landed.

**L2 — copies to the card.** Batch contiguous ranges into 1–4 MiB copies, copy only the
front of the next submission (the title-write boundary already exists), and prefer card-side
compare (already present) to re-sending unchanged bytes. Expected: 24 → ≤ 10 ms. Risk:
larger copies delay the first use; measure the first-frame-after-load path too.

**L3 — copyback.** Keep results on the card until the title actually reads them (the
`VICTORY_LAND_SKIP` path already does part of this); move the landing to a worker with a
fence, not the submitter. Expected: 11 → ≤ 4 ms. Risk: a read that arrives before the fence
must force a wait; count those and keep them under 1%.

**L4 — list translation.** 41,835–73,880 calls a frame in 241–407 pieces. Merge pieces per
submission, keep the six workers (ten was worse), and take the remaining per-submission work
off the submitter. Expected: lists' steps 48 → ≤ 15 ms. Risk: worker contention; the lock
wait is part of the gate.

**L5 — heap passes.** Already sliced and queued; move the pass to the aside thread when the
submitter is the constraining thread. Expected: 15 → ≤ 5 ms on the critical path.

**L6 — memory.** Nothing above holds if the host swaps: 21 GB committed, 185 MB free,
26–66k faults/s in the same scene. L1/L2 reduce page traffic, but the memory stage
(host_tex 2.9 GB, pool_tex 2.24 GB, shadow.rs:596 2.0 GB) must be evaluated with the same
gates: committed ≤ 17.4 GB in this scene and faults ≤ 10k/s, or the CPU wins are noise.

## 7. Risks and stop conditions

- **Host memory** is the hard stop. If P1 shows the removable CPU time is real but the scene
  cannot hold 17.4 GB committed and <10k faults/s, the plan stops at L1–L3 and reports the
  memory wall rather than claiming 30 fps.
- **The scene is a proxy.** No mouse/movement in the HLE input path; a claim of "gameplay 30"
  needs the user's own hands or a new input mapping, which is out of scope here.
- **Artifacts** (golden specks, white disc) are separate from this plan and must not be
  "fixed" by capping or hiding work; the measurement must use the same picture.
- **Ray tracing stays off.** It costs roughly half the frame rate and is not part of 30 fps.

## 8. Order, checkpoints, rollback

1. P0 baseline (no code) → keep the log as `docs/30fps-baseline.md` numbers.
2. P1 + P2 (no layer code; microbenchmarks only) → the go/no-go note.
3. L1 → tag `cp50-refresh-bitmap` (green tests + P0 scene).
4. L2 → tag `cp51-copy-batches`.
5. L3 → tag `cp52-land-async`.
6. L4/L5 only if the gate still misses.
7. P4 acceptance, then defaults and docs.

Every stage keeps the existing rollback tags (`cp42`–`cp48`) and never changes the legacy
profile's behaviour without its switch.

## 9. Immediate next actions

- P0: one 60 s house run on the current build, log kept.
- P1: tabulate the three runs' submitting-thread split.
- P2: export spans and copy ranges; write the two microbenchmarks (no layer changes).
- Only if both gates pass: start L1.
