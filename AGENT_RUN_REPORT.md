# D3D12 memory and submission audit

Branch `perf/d3d12-verified-gc` starts at `15f4ad9`. Measurements below come from earlier Series S runs on the Ryzen 7 3700X, RTX 3070 8 GiB and 16 GiB DDR4 system. They do not measure the effect of this branch.

## Handoff — WIP, verification incomplete

The owner requested an immediate push during verification. Resume from this branch. Do not deploy it as a verified performance build.

| Commit | Change | Verification at handoff |
|---|---|---|
| 4e6dc7b | Preserve executable and checksum locally, untrack screenshots, fix CI example extension | Clean diagnostics workspace build passed. Full suite had started when verification was interrupted. |
| 35aec29 | Fence-retire idle alias scratch and expose its committed allocation bytes | Equivalent initial patch built in default and diagnostics configurations. Earlier suite hit the inherited policy failure. Delivery commit has no certified full-suite result. |
| b6d5441 | Correct target accounting and add backing and shape census | Combined working source passed cargo check for all workspace targets with diagnostics. The targeted target-census accounting test passed. Full-suite result is pending. |
| Report D3D12 memory evidence and verification handoff | This report | Documentation only. |

For each delivery commit, use an independent clean worktree and a dedicated target directory for that worktree, or use the same clean worktree to check out each commit in order. Run these commands and record exit codes. Start at 4e6dc7b. The diagnostics test suite includes the new Windows GPU policy tests.

```powershell
$env:RUSTFLAGS = '-C target-cpu=znver2'
cargo build --locked --workspace --profile diag --features victory/diagnostics
cargo test --locked --no-fail-fast --workspace --features victory/diagnostics
git status --porcelain
```

No new game benchmark, AMD hardware test, or measured RAM, VRAM or FPS improvement is available. The warmed play launcher still points at its archived binary. The original full run was stopped at the owner's request. No shutdown was scheduled.

## Ranked evidence

1. **Physical RAM pressure at world entry.** In `docs/audit/series-s/sol_world_entry_control/stderr.log` at frame 3092, physical free was 1,435 MiB while commit headroom was 29,422 MiB. In the attribution run, dump 2 to 3 added 1,536 MiB in custom host-copy heaps and 1,472 MiB in GPU upload heaps at the same allocator site. These are heap allocations, not proof that each occupied slice duplicates another. The later snapshots lost 136,575 and 175,981 records. A watchdog termination cannot identify a driver fault.
2. **Local and non-local GPU memory pressure.** In `docs/audit/series-s/sol_world_entry_final_warm/run_metrics.json`, local usage reached 7,457 MiB against a 7,150 MiB budget. Peak non-local usage was 5,692 MiB, peak private commit 20,162 MiB and minimum available physical RAM 223 MiB. Texture pool capacity peaked at 2,304 MiB. Capacity includes free space. In the separate attribution run, the first two dumps showed an additional 704 MiB of placed texture heaps and 576 MiB of upload staging. The captures do not rank alias scratch against authoritative render targets. The source comment citing run 197 is historical evidence from a different run.
3. **Submission preparation during transitions.** The first heavy warmed interval reported 230.4 ms preparing, including 129.8 ms copying 154.6 MB and 2.1 ms of pipeline waits. The longest transitional frame was 7,839.3 ms. Later windows had 31–55 ms of refresh work. A single interval cannot establish that every copied byte is redundant. The user reported roughly 8–10 FPS in the good run. The run ended on request.
4. **Overlapping guest windows.** The late attribution snapshot had roughly 2,465 MiB in raw window lengths and 1,561 MiB in the generation-grouped union. Unknown generations and overlapping holders make that difference unsuitable as a physical savings estimate. `memory_dump.rs` serializes `residency::headroom()` as commit headroom, although the value is the minimum of sampled physical and commit availability. Use the independent runtime counters.

The raw local captures, dumps, and the shadPS4 study are under `docs/audit/series-s/` in the original checkout. No separate `memory-investigation/` directory was found in the searched project locations. The shadPS4 collector's useful lesson here is to distinguish identifying a cold object, removing lookup ownership and completing GPU retirement.

## Ownership review and deferred work

`texture::alias` acquires an Arc while recording both copy legs. `HostList::keep` retains the buffer's COM object until list reset. Scratch contents have no authority between alias copies. The reclaim worker removes only entries idle for 30 seconds and 60 frames with a single Arc and a single COM reference. Removal holds the lookup lock. The existing `host::retire_resource` receives the buffer outside that lock and applies submission retirement and burial lag. The new scratch line measures actual committed allocation requirements for entries still in the table. A decrease in that line can precede a decrease in DXGI usage.

`texture::upload_from` and the staging refresh path use upload contents across submissions and keep backing through list reset. The CPU fallback can share a pool block with other textures. Losing a slice does not necessarily release its heap. The before-image attached to a writable shadow participates in detecting or merging GPU changes. A guest VA alone cannot prove immutable content or equivalent backing after remap. No additional owner with a demonstrated redundant copy and a proven release point was identified in these captures.

Private spill is deferred. `resource::alias_of` resolves placed views sharing guest memory, `HostTexture::serial` distinguishes replacements, and descriptor slots can retain old host objects. A spill needs a backing-generation token covering **all** overlapping aliases and subresources, written-content versions, a host-RAM reservation, cancellation on touch/remap/release, queue dependencies, and descriptor rebinding before reuse. A depth twin has its own state and contents. First-page mapping and absence of references at a census instant do not establish these invariants. RAM headroom was already exhausted in the observed workload. No UMA substitution, eviction, guest writeback, present changes, or submission timing changes were justified.

## Target census

The resource diagnostics attribute each hosted copy to its actual allocation path, including pooled fallback and reserved textures, and distinguish depth, multisampled color and single-sample color. A target and its twins contribute to the logical target's shape total, while each backing contributes separately to the ownership count. Reserved texture bytes owned by the tile allocator stay with that allocator. Idle committed target contents have zero safely reclaimable bytes in this census. The dedicated allocation ledger excludes pool pieces. A smaller number in the corrected ledger is an accounting correction.

## Repository hygiene and validation scope

The original baseline failed the full workspace suite in `xtask::policy::tests::repository_passes_policy` with 15 findings. The three screenshots, diagnostic executable and checksum had been tracked, and the CI example had an unrecognized extension. The project asset-policy test was kept intact. The owner authorized keeping the executable and checksum local. The screenshots were already removed by upstream commit `f3bcd84`. Git now ignores the local copies and the CI example is still available as `docs/ci-example.yml`. Rebuild instructions are in `BUILD_INFO.md`. The cleanup had to precede performance verification. No further deletion was justified.

The initial scratch candidate `a4d4bc4` was left off the delivery branch because of the baseline policy failure. Its logic was replayed after repairing the baseline. Local untracked `BUILD.md`, `message.txt`, and `docs/audit/` predated the run. They are preserved in the original checkout. The delivery branch has a separate worktree at `F:\GTA 6\VIctory-perf`.

One verification attempt reused a Cargo target directory across worktrees. The core test binary contained the former worktree path in its compile-time manifest directory. Removing that worktree caused the path-protection tests to fail. The delivery verification uses a dedicated target directory. No policy tests were disabled.

**Candidates for manual deletion.** The historical executable, checksum, and three screenshots under the original checkout may be archived elsewhere at the owner's discretion. Retain the run captures, shared shader cache, SDK directories, test fixtures, and local build notes. The old executable is a documented comparison point.

## A/B procedure

1. Build baseline `15f4ad9` and branch tip in separate directories with the same pinned toolchain, Zen 2 flags and diagnostics profile. Record both executable hashes. Use the same driver, F1 settings, save and identical initial warmed-cache copies.
2. Run the local `docs/audit/series-s/tools/series_s_experiment_launcher.ps1` for each executable with `-Executable`, its full `-BuildCommit`, its `-ExpectedSha256`, a fresh `-RunDir`, its cache copy via `-CacheDir`, `-WindowKb 512 -SoftViews -TextureNoWait -AddressDump -MaxSeconds 900`. Use identical options across arms. Alternate A/B/B/A. Label cutoff runs separately.
3. Use the same save and route. Capture menu, first controllable world frame, end of a 180-second route, and after at least 60 more rendered frames and 30 seconds at one fixed viewpoint. Create `snapshot.request` in the capture directory for each point. Create `drain.request` for paired direct-queue observations. That drain has partial GPU and CPU copy-back coverage. Keep route timing benchmarks separate from drain runs. Compare scratch table bytes, target composition, unique parent heap bytes, pending retirement, local/non-local budget and usage, physical free, private commit and working set. Reject truncated dump joins as exact counts. Compare native frame p50/p95/p99, copy/refresh/submit time and visible transitions. Repeat timing runs with dump instrumentation disabled.
4. Check the same scene on AMD hardware for correct alias reads, lighting, depth and water through reuse and restart. Neither unit tests nor NVIDIA traces establish visual parity on AMD. Accept a memory or FPS improvement only after repeated comparable measurements.
